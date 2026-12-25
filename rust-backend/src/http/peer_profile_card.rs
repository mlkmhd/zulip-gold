//! Wire projection for an already authorized peer-profile snapshot.
//!
//! The reader must apply Django-compatible target selection, mask delivery
//! email and resolve avatars before calling this serializer.

use std::collections::BTreeMap;

use super::single_presence::{PathSelector, SelectedUser, SelectorPolicy};

use serde::{Deserialize, Serialize};
use tokio_postgres::{Error, GenericClient, Row};

use super::own_profile::{AvatarSnapshot, ProfileReadRehearsal};
use super::own_profile_presentation::{AvatarKind, TimezoneAliases, avatar_kind, system_bot};
use crate::avatar_source_plan::{AvatarSourcePlan, select};
use crate::draft_recipients::shares_recipient;

#[derive(Debug, Deserialize)]
pub struct ProfileField {
    pub(super) value: String,
    #[serde(default, deserialize_with = "present")]
    pub(super) rendered_value: Option<Option<String>>,
}

fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

impl Serialize for ProfileField {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Field<'a> {
            value: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            rendered_value: Option<&'a Option<String>>,
        }
        Field {
            value: &self.value,
            rendered_value: self.rendered_value.as_ref(),
        }
        .serialize(serializer)
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub struct ProfileCard {
    pub email: String,
    pub user_id: i32,
    pub avatar_source: String,
    pub avatar_version: i16,
    pub is_admin: bool,
    pub is_owner: bool,
    pub is_guest: bool,
    pub role: i16,
    pub is_bot: bool,
    pub full_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    pub is_active: bool,
    pub date_joined: String,
    pub delivery_email: Option<String>,
    pub is_imported_stub: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_deleted: bool,
    pub avatar_url: Option<String>,
    #[serde(flatten)]
    pub bot: Option<BotCard>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile_data: Option<BTreeMap<i64, ProfileField>>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct BotCard {
    pub bot_type: Option<i16>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_system_bot: bool,
    pub bot_owner_id: Option<i32>,
}

pub fn success_body(card: &ProfileCard) -> Result<Vec<u8>, serde_json::Error> {
    #[derive(Serialize)]
    struct Payload<'a> {
        result: &'static str,
        msg: &'static str,
        user: &'a ProfileCard,
    }

    let mut body = serde_json::to_vec(&Payload {
        result: "success",
        msg: "",
        user: card,
    })?;
    body.push(b'\n');
    Ok(body)
}

macro_rules! peer_profile_rows {
    ($target_filter:literal) => {
        concat!(
            "WITH RECURSIVE actor AS (
        SELECT id, realm_id, role FROM zulip.zerver_userprofile
         WHERE id = $1 AND realm_id = $2 AND is_active
    ), member_groups(id) AS (
        SELECT m.user_group_id FROM zulip.zerver_usergroupmembership AS m
          JOIN actor ON actor.id = m.user_profile_id AND actor.role = 600
        UNION
        SELECT relation.supergroup_id FROM zulip.zerver_groupgroupmembership AS relation
          JOIN member_groups AS g ON g.id = relation.subgroup_id
    )
    SELECT u.email, u.id, u.avatar_source, u.avatar_version, u.role,
           u.is_bot, u.full_name, u.timezone, u.is_active,
           to_char(u.date_joined AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI') || '+00:00',
           u.delivery_email, u.is_imported_stub, u.is_deleted, u.bot_type, u.bot_owner_id,
           u.email_address_visibility, actor.role,
           u.is_bot OR u.id = actor.id OR actor.role <> 600
               OR policy.name = 'role:everyone'
               OR EXISTS (SELECT 1 FROM member_groups AS g WHERE g.id = policy.usergroup_ptr_id)
               OR ",
            shares_recipient!(),
            "
      FROM zulip.zerver_userprofile AS u
      JOIN actor ON actor.realm_id = u.realm_id
      JOIN zulip.zerver_realm AS realm ON realm.id = actor.realm_id
      JOIN zulip.zerver_namedusergroup AS policy
        ON policy.usergroup_ptr_id = realm.can_access_all_users_group_id
       AND policy.realm_id = realm.id AND policy.is_system_group
       AND policy.name IN ('role:everyone', 'role:members')
     WHERE ",
            $target_filter
        )
    };
}
const PEER_PROFILE_ROW: &str = peer_profile_rows!("u.id = $3");
const PEER_PROFILE_EMAIL_ROW: &str = peer_profile_rows!(
    "
    UPPER(u.delivery_email::text) = UPPER($3::text)
    AND (
        u.email_address_visibility = 1
        OR (actor.role IN (100, 200, 300, 400) AND u.email_address_visibility = 2)
        OR (actor.role IN (100, 200) AND u.email_address_visibility = 3)
        OR (actor.role IN (100, 200, 300) AND u.email_address_visibility = 5)
    )"
);

const CUSTOM_FIELDS: &str = "
    SELECT field.id, field.field_type, val.value, val.rendered_value
      FROM zulip.zerver_customprofilefieldvalue AS val
      JOIN zulip.zerver_customprofilefield AS field ON field.id = val.field_id
     WHERE val.user_profile_id = $1";

pub struct AvatarInput<'a> {
    pub id: i32,
    pub realm: i32,
    pub source: &'a str,
    pub version: i16,
    pub delivery_email: &'a str,
    pub may_use_client_gravatar: bool,
}

pub enum AvatarResult {
    ClientGravatar,
    ServerUrl(String),
}

#[derive(Debug)]
pub enum ReadError {
    Database(Error),
    AvatarUnavailable,
    InsufficientPermission,
    EmailPolicyUnavailable,
    MalformedDirectoryFields(serde_json::Error),
}

impl From<Error> for ReadError {
    fn from(error: Error) -> Self {
        Self::Database(error)
    }
}

pub(super) fn may_show_delivery_email(own: bool, role: i16, visibility: i16) -> bool {
    own || match role {
        100 | 200 => matches!(visibility, 1 | 2 | 3 | 5),
        300 => matches!(visibility, 1 | 2 | 5),
        400 => matches!(visibility, 1 | 2),
        600 => visibility == 1,
        _ => false,
    }
}

#[derive(Clone, Copy)]
pub struct CardSelection<T = i32> {
    pub actor: i32,
    pub realm: i32,
    pub target: T,
    pub include_fields: bool,
    pub client_gravatar: bool,
}

enum PeerTarget<'a> {
    Numeric(i32),
    RealEmail(&'a str),
}

impl<T> CardSelection<T> {
    fn with_target<U>(self, target: U) -> CardSelection<U> {
        CardSelection {
            actor: self.actor,
            realm: self.realm,
            target,
            include_fields: self.include_fields,
            client_gravatar: self.client_gravatar,
        }
    }
}

/// Select the target only within the authenticated realm.
/// Guests without access get a distinct error before any presentation work.
/// Inactive targets remain visible under the same rules as active targets.
async fn read_peer_snapshot(
    db: &impl GenericClient,
    selection: CardSelection<PeerTarget<'_>>,
    aliases: &TimezoneAliases,
    resolve_avatar: impl FnOnce(AvatarInput<'_>) -> Option<AvatarResult>,
    is_system_bot: impl FnOnce(&str) -> bool,
) -> Result<Option<ProfileCard>, ReadError> {
    let candidate = match selection.target {
        PeerTarget::Numeric(target) => {
            db.query_opt(
                PEER_PROFILE_ROW,
                &[&selection.actor, &selection.realm, &target],
            )
            .await?
        }
        PeerTarget::RealEmail(email) => {
            db.query_opt(
                PEER_PROFILE_EMAIL_ROW,
                &[&selection.actor, &selection.realm, &email],
            )
            .await?
        }
    };
    let Some(row) = candidate else {
        return Ok(None);
    };
    if !row.try_get::<_, bool>(17)? {
        return Err(ReadError::InsufficientPermission);
    }
    let id: i32 = row.try_get(1)?;
    let profile_data = if selection.include_fields && !row.try_get::<_, bool>(5)? {
        let mut fields = BTreeMap::new();
        for field in db.query(CUSTOM_FIELDS, &[&id]).await? {
            let field_type: i16 = field.try_get(1)?;
            let rendered_value = if matches!(field_type, 1 | 2) {
                Some(field.try_get(3)?)
            } else {
                None
            };
            let field_id: i64 = field.try_get(0)?;
            fields.insert(
                field_id,
                ProfileField {
                    value: field.try_get(2)?,
                    rendered_value,
                },
            );
        }
        Some(fields)
    } else {
        None
    };
    project_card(
        &row,
        CardPresentation {
            viewer: Some(selection.actor),
            realm: selection.realm,
            client_gravatar: selection.client_gravatar,
            aliases,
        },
        profile_data,
        resolve_avatar,
        is_system_bot,
    )
    .map(Some)
}

pub(super) struct CardPresentation<'a> {
    pub(super) viewer: Option<i32>,
    pub(super) realm: i32,
    pub(super) client_gravatar: bool,
    pub(super) aliases: &'a TimezoneAliases,
}

pub(super) fn project_card(
    row: &Row,
    CardPresentation {
        viewer,
        realm,
        client_gravatar,
        aliases,
    }: CardPresentation<'_>,
    profile_data: Option<BTreeMap<i64, ProfileField>>,
    resolve_avatar: impl FnOnce(AvatarInput<'_>) -> Option<AvatarResult>,
    is_system_bot: impl FnOnce(&str) -> bool,
) -> Result<ProfileCard, ReadError> {
    let email: String = row.try_get(0)?;
    let id: i32 = row.try_get(1)?;
    let avatar_source: String = row.try_get(2)?;
    let avatar_version: i16 = row.try_get(3)?;
    let role: i16 = row.try_get(4)?;
    let is_bot: bool = row.try_get(5)?;
    let timezone: &str = row.try_get(7)?;
    let delivery_email: String = row.try_get(10)?;
    let email_visibility: i16 = row.try_get(15)?;
    let actor_role: i16 = row.try_get(16)?;
    let may_use_client_gravatar = email_visibility == 1 && client_gravatar;
    let avatar_url = match resolve_avatar(AvatarInput {
        id,
        realm,
        source: &avatar_source,
        version: avatar_version,
        delivery_email: &delivery_email,
        may_use_client_gravatar,
    })
    .ok_or(ReadError::AvatarUnavailable)?
    {
        AvatarResult::ClientGravatar if may_use_client_gravatar => None,
        AvatarResult::ClientGravatar => return Err(ReadError::AvatarUnavailable),
        AvatarResult::ServerUrl(url) => Some(url),
    };
    let bot = if is_bot {
        Some(BotCard {
            bot_type: row.try_get(13)?,
            is_system_bot: is_system_bot(&email),
            bot_owner_id: row.try_get(14)?,
        })
    } else {
        None
    };
    Ok(ProfileCard {
        email,
        user_id: id,
        avatar_source,
        avatar_version,
        is_admin: matches!(role, 100 | 200),
        is_owner: role == 100,
        is_guest: role == 600,
        role,
        is_bot,
        full_name: row.try_get(6)?,
        timezone: viewer.map(|_| aliases.canonical(timezone).to_string()),
        is_active: row.try_get(8)?,
        date_joined: {
            let iso: String = row.try_get(9)?;
            if viewer.is_none() {
                iso[..10].to_owned()
            } else {
                iso
            }
        },
        delivery_email: viewer
            .filter(|viewer| may_show_delivery_email(id == *viewer, actor_role, email_visibility))
            .map(|_| delivery_email),
        is_imported_stub: row.try_get(11)?,
        is_deleted: row.try_get(12)?,
        avatar_url,
        bot,
        profile_data,
    })
}

/// Runtime avatar settings are shared with the self-profile reader.
/// The peer client-gravatar flag never affects system or stored avatars.
pub async fn read_numeric_with_runtime_presentation(
    db: &impl GenericClient,
    selection: CardSelection,
    presentation: &ProfileReadRehearsal,
) -> Result<Option<ProfileCard>, ReadError> {
    let selection = selection.with_target(PeerTarget::Numeric(selection.target));
    read_with_runtime_presentation(db, selection, presentation).await
}

/// Read a real delivery-email selector after the caller classifies any
/// compatible dummy-address forms. Hidden addresses and missing targets
/// deliberately have the same lookup outcome.
pub async fn read_email_with_runtime_presentation(
    db: &impl GenericClient,
    selection: CardSelection<&str>,
    presentation: &ProfileReadRehearsal,
) -> Result<Option<ProfileCard>, ReadError> {
    let email = selection
        .target
        .trim_matches(|ch: char| ch.is_whitespace() || ('\u{001c}'..='\u{001f}').contains(&ch));
    let selection = selection.with_target(PeerTarget::RealEmail(email));
    read_with_runtime_presentation(db, selection, presentation).await
}

async fn read_with_runtime_presentation(
    db: &impl GenericClient,
    selection: CardSelection<PeerTarget<'_>>,
    presentation: &ProfileReadRehearsal,
) -> Result<Option<ProfileCard>, ReadError> {
    read_peer_snapshot(
        db,
        selection,
        &presentation.aliases,
        |input| resolve_runtime_avatar(input, presentation),
        |email| system_bot(email, &presentation.system_bot_emails),
    )
    .await
}

pub(super) fn resolve_runtime_avatar(
    input: AvatarInput<'_>,
    presentation: &ProfileReadRehearsal,
) -> Option<AvatarResult> {
    let kind = avatar_kind(
        input.delivery_email,
        input.source,
        &presentation.system_bot_emails,
    );
    if kind != AvatarKind::SystemBot
        && select(
            input.source,
            input.may_use_client_gravatar && presentation.gravatar_enabled,
        ) == AvatarSourcePlan::ClientGravatar
    {
        return Some(AvatarResult::ClientGravatar);
    }
    presentation
        .avatars()
        .resolve(
            AvatarSnapshot {
                user_id: input.id,
                realm_id: input.realm,
                version: input.version,
                source: input.source,
                delivery_email: input.delivery_email,
                kind,
            },
            |asset, check| presentation.assets.lookup(asset, check),
        )
        .map(|avatar| AvatarResult::ServerUrl(avatar.url.into_owned()))
}

/// Django uses an anchored-at-start regexp, but does not require the
/// remaining address to end at the configured fake-email domain.
/// The domain and decimal table are trusted deployment inputs.
fn dummy_target(raw: &str, domain: &str, digits: &SelectorPolicy) -> Option<Option<i32>> {
    let (id, suffix) = raw.strip_prefix("user")?.split_once('@')?;
    if domain.is_empty()
        || !suffix.starts_with(domain)
        || id.is_empty()
        || id.contains(['_', '+', '-'])
        || id.chars().any(char::is_whitespace)
    {
        return None;
    }
    match digits.classify(id) {
        PathSelector::Selected(SelectedUser::Id(id)) => Some(Some(id)),
        PathSelector::OutOfRangeId => Some(None),
        PathSelector::Selected(SelectedUser::VisibleEmail(_)) => None,
    }
}

/// Classify legacy synthetic addresses before checking visibility of real
/// delivery-email addresses. This module does not select the trusted domain
/// from the request and remains outside production HTTP routing.
pub async fn read_compatible_email_with_runtime_presentation(
    db: &impl GenericClient,
    selection: CardSelection<&str>,
    domain: &str,
    digits: &SelectorPolicy,
    presentation: &ProfileReadRehearsal,
) -> Result<Option<ProfileCard>, ReadError> {
    match dummy_target(selection.target, domain, digits) {
        Some(Some(id)) => {
            read_numeric_with_runtime_presentation(db, selection.with_target(id), presentation)
                .await
        }
        Some(None) => Ok(None),
        None => read_email_with_runtime_presentation(db, selection, presentation).await,
    }
}

/// Email aliases have additional trusted per-realm compatibility metadata
/// alongside the shared profile presentation settings.
pub struct EmailRehearsal {
    presentation: ProfileReadRehearsal,
    domains: BTreeMap<i32, String>,
    digits: SelectorPolicy,
}

impl EmailRehearsal {
    pub fn from_pilot_directory(directory: &std::path::Path) -> std::io::Result<Self> {
        use std::{
            fs,
            io::{self, Read},
        };
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Config {
            format: u32,
            domains: BTreeMap<i32, String>,
            max_integer_digits: usize,
            decimal_digits: BTreeMap<char, u8>,
        }
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid peer email policy");
        let presentation = ProfileReadRehearsal::from_pilot_directory(directory)?;
        let path = directory.join("email-policy.json");
        let meta = fs::symlink_metadata(&path)?;
        if !meta.file_type().is_file() || meta.len() > 65_536 {
            return Err(invalid());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o077 != 0 {
                return Err(invalid());
            }
        }
        let mut bytes = Vec::new();
        fs::File::open(path)?.take(65_537).read_to_end(&mut bytes)?;
        if bytes.len() > 65_536 {
            return Err(invalid());
        }
        let config: Config = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        if config.format != 1
            || config.domains.is_empty()
            || config.decimal_digits.is_empty()
            || config.domains.iter().any(|(realm, domain)| {
                *realm <= 0
                    || domain.is_empty()
                    || domain.len() > 255
                    || domain.chars().any(|ch| {
                        ch.is_control() || ch.is_whitespace() || matches!(ch, '/' | '\\' | '@')
                    })
            })
        {
            return Err(invalid());
        }
        Ok(Self {
            presentation,
            domains: config.domains,
            digits: SelectorPolicy::from_python(config.decimal_digits, config.max_integer_digits)
                .ok_or_else(invalid)?,
        })
    }

    pub async fn read(
        &self,
        db: &impl GenericClient,
        selection: CardSelection<&str>,
    ) -> Result<Option<ProfileCard>, ReadError> {
        let domain = self
            .domains
            .get(&selection.realm)
            .ok_or(ReadError::EmailPolicyUnavailable)?;
        read_compatible_email_with_runtime_presentation(
            db,
            selection,
            domain,
            &self.digits,
            &self.presentation,
        )
        .await
    }
}
