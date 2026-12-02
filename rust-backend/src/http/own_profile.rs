//! Unrouted self-profile projection. It does not authenticate or select other users.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
};

use serde::Serialize;
use tokio_postgres::{Error, GenericClient};

use super::own_profile_presentation::{
    AvatarKind, AvatarUploadUrls, BotAsset, BotAssetCheck, BotAvatarPolicy, DefaultAvatarPolicy,
    Presentation, ProfileStaticAssets, ResolvedAvatar, TimezoneAliases, avatar_kind, system_bot,
};
use super::unicode_lowercase::UnicodeLowercase;
use crate::own_profile_payload::{CustomField, Facts, assemble};

pub use crate::own_profile_payload::OwnProfile;

/// Encode the successful GET body in the supported Django native bridge's
/// field order, including the response newline. This does not register a route.
pub fn success_body(profile: &OwnProfile) -> Result<Vec<u8>, serde_json::Error> {
    #[derive(Serialize)]
    struct Payload<'a> {
        result: &'static str,
        msg: &'static str,
        #[serde(flatten)]
        profile: &'a OwnProfile,
    }

    let mut body = serde_json::to_vec(&Payload {
        result: "success",
        msg: "",
        profile,
    })?;
    body.push(b'\n');
    Ok(body)
}

const PROFILE: &str = r#"
    SELECT u.id, u.email, u.delivery_email, u.full_name, u.avatar_source, u.avatar_version,
           u.role, u.is_bot, u.bot_type, u.bot_owner_id, u.is_active,
           u.timezone, u.is_imported_stub, u.is_deleted,
           to_char(u.date_joined AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI') || '+00:00' AS joined,
           COALESCE(
               (SELECT um.message_id::bigint
                  FROM zulip.zerver_usermessage AS um
                 WHERE um.user_profile_id = u.id
              ORDER BY um.message_id DESC
                 LIMIT 1),
               -1::bigint
           ) AS max_message_id
      FROM zulip.zerver_userprofile AS u
     WHERE u.id = $1 AND u.realm_id = $2 AND u.is_active
"#;

const CUSTOM_VALUES: &str = "
    SELECT field.id, field.field_type, field_value.value, field_value.rendered_value
      FROM zulip.zerver_customprofilefieldvalue AS field_value
      JOIN zulip.zerver_customprofilefield AS field ON field.id = field_value.field_id
     WHERE field_value.user_profile_id = $1 AND field.realm_id = $2";

#[derive(Debug)]
pub enum ReadError {
    Database(Error),
    AvatarContextMismatch,
    AvatarUnavailable,
}

impl From<Error> for ReadError {
    fn from(error: Error) -> Self {
        Self::Database(error)
    }
}

/// Project GET /users/me data for a principal already authenticated in the
/// caller's realm. Both IDs must come from authentication, not the URL.
/// The query returns no result if the account is no longer active in that realm.
pub async fn read_authenticated(
    db: &impl GenericClient,
    authenticated_user_id: i32,
    authenticated_realm_id: i32,
    presentation: Presentation<'_>,
) -> Result<Option<OwnProfile>, ReadError> {
    read_with_avatar_provider(
        db,
        authenticated_user_id,
        authenticated_realm_id,
        presentation.system_bot_emails,
        presentation.timezone_aliases,
        |_| Some(presentation.avatar),
    )
    .await
}

/// Current account facts provided only after the authenticated lookup.
pub struct AvatarSnapshot<'a> {
    pub user_id: i32,
    pub realm_id: i32,
    pub version: i16,
    pub source: &'a str,
    pub delivery_email: &'a str,
    pub kind: AvatarKind,
}

/// Use the same non-secret Python Unicode table as the existing Rust
/// listeners instead of relying on the Rust toolchain's Unicode version.
pub struct AvatarEmailLowercase(UnicodeLowercase);

impl AvatarEmailLowercase {
    pub fn load(path: &Path) -> io::Result<Self> {
        UnicodeLowercase::load(path).map(Self)
    }

    pub fn lower(&self, email: &str) -> String {
        self.0.lower(email)
    }
}

/// A coherent generation of trusted server settings. The caller owns the
/// lifetime of those settings, including the private storage salt.
pub struct ProfileAvatars<'a> {
    pub default: DefaultAvatarPolicy<'a>,
    pub bot: BotAvatarPolicy<'a>,
    pub upload: AvatarUploadUrls<'a>,
    pub storage_salt: &'a str,
    pub lowercase: &'a AvatarEmailLowercase,
}

impl ProfileAvatars<'_> {
    pub fn resolve(
        &self,
        snapshot: AvatarSnapshot<'_>,
        lookup: impl FnOnce(&str, BotAssetCheck) -> Option<BotAsset>,
    ) -> Option<ResolvedAvatar<'static>> {
        let url = match snapshot.kind {
            AvatarKind::Stored => self.upload.stored(
                snapshot.user_id,
                snapshot.realm_id,
                snapshot.version,
                self.storage_salt,
            ),
            AvatarKind::SystemBot => self.bot.resolve(snapshot.delivery_email, lookup),
            AvatarKind::Default => self.default.resolve(
                snapshot.realm_id,
                snapshot.version,
                snapshot.delivery_email,
                |email| self.lowercase.lower(email),
                |asset| match lookup(asset, BotAssetCheck::Unchecked)? {
                    BotAsset::Url(url) => Some(url),
                    BotAsset::Missing => None,
                },
            ),
        }?;
        Some(ResolvedAvatar {
            user_id: snapshot.user_id,
            realm_id: snapshot.realm_id,
            version: snapshot.version,
            kind: snapshot.kind,
            url: url.into(),
        })
    }
}

/// Owned configuration for a private authenticated listener rehearsal.
/// The normal binary never supplies this configuration.
pub struct ProfileReadRehearsal {
    pub system_bot_emails: BTreeSet<String>,
    pub welcome_email: String,
    pub notification_email: String,
    pub gateway_email: String,
    pub gravatar_enabled: bool,
    pub gravatar_overrides: BTreeMap<i32, bool>,
    pub default_avatar_uri: Option<String>,
    pub storage_salt: String,
    pub lowercase: AvatarEmailLowercase,
    pub aliases: TimezoneAliases,
    pub assets: ProfileStaticAssets,
}

impl ProfileReadRehearsal {
    pub(super) async fn read(
        &self,
        db: &impl GenericClient,
        user: i32,
        realm: i32,
    ) -> Result<Option<OwnProfile>, ReadError> {
        let avatars = ProfileAvatars {
            default: DefaultAvatarPolicy {
                gravatar_enabled: self.gravatar_enabled,
                gravatar_realm_overrides: &self.gravatar_overrides,
                default_avatar_uri: self.default_avatar_uri.as_deref(),
            },
            bot: BotAvatarPolicy {
                welcome_email: &self.welcome_email,
                notification_email: &self.notification_email,
                gateway_email: &self.gateway_email,
                check: BotAssetCheck::ProductionStorage,
            },
            upload: AvatarUploadUrls::Local,
            storage_salt: &self.storage_salt,
            lowercase: &self.lowercase,
        };
        read_with_avatar_provider(
            db,
            user,
            realm,
            &self.system_bot_emails,
            &self.aliases,
            |snapshot| avatars.resolve(snapshot, |asset, check| self.assets.lookup(asset, check)),
        )
        .await
    }
}

/// Resolve an avatar on each read using a trusted in-process provider, never
/// request input. This boundary does not register a provider or an HTTP route.
pub async fn read_with_avatar_provider<'a>(
    db: &impl GenericClient,
    authenticated_user_id: i32,
    authenticated_realm_id: i32,
    system_bot_emails: &BTreeSet<String>,
    timezone_aliases: &TimezoneAliases,
    resolve: impl FnOnce(AvatarSnapshot<'_>) -> Option<ResolvedAvatar<'a>>,
) -> Result<Option<OwnProfile>, ReadError> {
    let args: &[&(dyn tokio_postgres::types::ToSql + Sync)] =
        &[&authenticated_user_id, &authenticated_realm_id];
    let Some(row) = db.query_opt(PROFILE, args).await? else {
        return Ok(None);
    };
    let is_bot: bool = row.try_get("is_bot")?;
    let raw_timezone: String = row.try_get("timezone")?;
    let timezone = timezone_aliases.canonical(&raw_timezone).to_owned();
    let email: String = row.try_get("email")?;
    let delivery_email: String = row.try_get("delivery_email")?;
    let avatar_source: String = row.try_get("avatar_source")?;
    let avatar_version = row.try_get("avatar_version")?;
    let kind = avatar_kind(&delivery_email, &avatar_source, system_bot_emails);
    let avatar = resolve(AvatarSnapshot {
        user_id: authenticated_user_id,
        realm_id: authenticated_realm_id,
        version: avatar_version,
        source: &avatar_source,
        delivery_email: &delivery_email,
        kind,
    })
    .ok_or(ReadError::AvatarUnavailable)?;
    if avatar.user_id != authenticated_user_id
        || avatar.realm_id != authenticated_realm_id
        || avatar.version != avatar_version
        || avatar.kind != kind
    {
        return Err(ReadError::AvatarContextMismatch);
    }

    let mut fields: Vec<CustomField> = Vec::new();
    if !is_bot {
        for field in db.query(CUSTOM_VALUES, args).await? {
            fields.push((
                field.try_get("id")?,
                field.try_get("field_type")?,
                field.try_get("value")?,
                field.try_get("rendered_value")?,
            ));
        }
    }
    let is_system_bot = is_bot && system_bot(&email, system_bot_emails);
    Ok(Some(assemble(
        Facts {
            user_id: row.try_get("id")?,
            email,
            // Django's delivery-email visibility rule always permits the user themself.
            delivery_email,
            full_name: row.try_get("full_name")?,
            avatar_source,
            avatar_version,
            role: row.try_get("role")?,
            is_bot,
            is_active: row.try_get("is_active")?,
            date_joined: row.try_get("joined")?,
            is_imported_stub: row.try_get("is_imported_stub")?,
            is_deleted: row.try_get("is_deleted")?,
            max_message_id: row.try_get("max_message_id")?,
        },
        avatar.url.into_owned(),
        timezone,
        row.try_get("bot_type")?,
        row.try_get("bot_owner_id")?,
        is_system_bot,
        fields,
    )))
}
