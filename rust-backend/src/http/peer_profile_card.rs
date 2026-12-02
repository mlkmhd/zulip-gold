//! Wire projection for an already authorized peer-profile snapshot.
//!
//! The reader must apply Django-compatible target selection, mask delivery
//! email and resolve avatars before calling this serializer.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use tokio_postgres::{Error, GenericClient};

use super::own_profile::{AvatarSnapshot, ProfileReadRehearsal};
use super::own_profile_presentation::{AvatarKind, TimezoneAliases, avatar_kind, system_bot};
use crate::avatar_source_plan::{AvatarSourcePlan, select};

#[derive(Debug, Deserialize)]
pub struct ProfileField {
    value: String,
    #[serde(default, deserialize_with = "present")]
    rendered_value: Option<Option<String>>,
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
    pub timezone: String,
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

const PEER_PROFILE_ROW: &str = "
    SELECT u.email, u.id, u.avatar_source, u.avatar_version, u.role,
           u.is_bot, u.full_name, u.timezone, u.is_active,
           to_char(u.date_joined AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI') || '+00:00',
           u.delivery_email, u.is_imported_stub, u.is_deleted, u.bot_type, u.bot_owner_id,
           u.email_address_visibility, actor.role
      FROM zulip.zerver_userprofile AS u
      JOIN zulip.zerver_userprofile AS actor ON actor.realm_id = u.realm_id
     WHERE actor.id = $1 AND actor.realm_id = $2 AND actor.is_active
       AND u.id = $3";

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
}

impl From<Error> for ReadError {
    fn from(error: Error) -> Self {
        Self::Database(error)
    }
}

fn may_show_delivery_email(own: bool, role: i16, visibility: i16) -> bool {
    own || match role {
        100 | 200 => matches!(visibility, 1 | 2 | 3 | 5),
        300 => matches!(visibility, 1 | 2 | 5),
        400 => matches!(visibility, 1 | 2),
        600 => visibility == 1,
        _ => false,
    }
}

#[derive(Clone, Copy)]
pub struct CardSelection {
    pub actor: i32,
    pub realm: i32,
    pub target: i32,
    pub include_fields: bool,
    pub client_gravatar: bool,
}

/// The target ID must come from the caller's authorized target lookup, not
/// directly from a request. This reader independently enforces the actor's
/// realm and delivery-email visibility, but does not decide which users a
/// guest can access.
pub async fn read_authorized_snapshot(
    db: &impl GenericClient,
    selection: CardSelection,
    aliases: &TimezoneAliases,
    resolve_avatar: impl FnOnce(AvatarInput<'_>) -> Option<AvatarResult>,
    is_system_bot: impl FnOnce(&str) -> bool,
) -> Result<Option<ProfileCard>, ReadError> {
    let Some(row) = db
        .query_opt(
            PEER_PROFILE_ROW,
            &[&selection.actor, &selection.realm, &selection.target],
        )
        .await?
    else {
        return Ok(None);
    };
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
    let may_use_client_gravatar = email_visibility == 1 && selection.client_gravatar;
    let avatar_url = match resolve_avatar(AvatarInput {
        id,
        realm: selection.realm,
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
    let profile_data = if selection.include_fields && !is_bot {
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
    Ok(Some(ProfileCard {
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
        timezone: aliases.canonical(timezone).to_string(),
        is_active: row.try_get(8)?,
        date_joined: row.try_get(9)?,
        delivery_email: may_show_delivery_email(
            id == selection.actor,
            actor_role,
            email_visibility,
        )
        .then_some(delivery_email),
        is_imported_stub: row.try_get(11)?,
        is_deleted: row.try_get(12)?,
        avatar_url,
        bot,
        profile_data,
    }))
}

/// Runtime avatar settings are shared with the self-profile reader.
/// The peer client-gravatar flag never affects system or stored avatars.
pub async fn read_authorized_with_runtime_presentation(
    db: &impl GenericClient,
    selection: CardSelection,
    presentation: &ProfileReadRehearsal,
) -> Result<Option<ProfileCard>, ReadError> {
    let avatars = presentation.avatars();
    read_authorized_snapshot(
        db,
        selection,
        &presentation.aliases,
        |input| {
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
            avatars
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
        },
        |email| system_bot(email, &presentation.system_bot_emails),
    )
    .await
}
