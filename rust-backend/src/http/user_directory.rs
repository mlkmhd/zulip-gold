//! Independently select the visible IDs for the authenticated directory.

use std::{collections::BTreeMap, sync::LazyLock};

use serde::Serialize;
use tokio_postgres::{Error, GenericClient};

use super::{
    own_profile::ProfileReadRehearsal,
    own_profile_presentation::{AvatarKind, avatar_kind, gravatar_url, system_bot},
    peer_profile_card::{
        AvatarInput, AvatarResult, CardPresentation, ProfileCard, ProfileField, ReadError,
        project_card, resolve_runtime_avatar,
    },
};

const AUTHENTICATED_VISIBILITY: &str = "
    WITH RECURSIVE actor AS (
        SELECT id, realm_id, role
          FROM zulip.zerver_userprofile
         WHERE id = $1 AND realm_id = $2 AND is_active
    ), member_groups(id) AS (
        SELECT m.user_group_id
          FROM zulip.zerver_usergroupmembership AS m
          JOIN actor ON actor.id = m.user_profile_id AND actor.role = 600
        UNION
        SELECT relation.supergroup_id
          FROM zulip.zerver_groupgroupmembership AS relation
          JOIN member_groups AS g ON g.id = relation.subgroup_id
    ), shared_users(id) AS (
        SELECT DISTINCT sub.user_profile_id
          FROM actor
          JOIN zulip.zerver_subscription AS own ON own.user_profile_id = actor.id AND own.active
          JOIN zulip.zerver_recipient AS recipient ON recipient.id = own.recipient_id
          JOIN zulip.zerver_subscription AS sub ON sub.recipient_id = own.recipient_id AND sub.active
         WHERE actor.role = 600 AND (recipient.type = 3 OR (recipient.type = 2 AND sub.is_user_active))
    ), visible AS NOT MATERIALIZED (
    SELECT u.id, u.full_name, u.role, u.is_active, u.is_bot, u.is_mirror_dummy,
           actor.id AS viewer, actor.role AS viewer_role, realm.deactivated
      FROM zulip.zerver_userprofile AS u
      JOIN actor ON actor.realm_id = u.realm_id
      JOIN zulip.zerver_realm AS realm ON realm.id = actor.realm_id
      JOIN zulip.zerver_namedusergroup AS policy
        ON policy.usergroup_ptr_id = realm.can_access_all_users_group_id
       AND policy.realm_id = realm.id AND policy.is_system_group
       AND policy.name IN ('role:everyone', 'role:members')
      LEFT JOIN shared_users AS shared ON shared.id = u.id
     WHERE (
         actor.role <> 600 OR u.id = actor.id OR u.is_bot OR shared.id IS NOT NULL
         OR policy.name = 'role:everyone'
         OR EXISTS (SELECT 1 FROM member_groups AS g WHERE g.id = policy.usergroup_ptr_id)
     ))";

/// IDs are stable and deduplicated. An explicit empty filter means no users,
/// while a missing filter uses the server's full or bot-plus-self mode.
/// This does not expose a route or grant spectator access.
pub async fn authenticated_ids(
    db: &impl GenericClient,
    actor: i32,
    realm: i32,
    ids: Option<&[i32]>,
    partial: bool,
) -> Result<Vec<i32>, Error> {
    static SQL: LazyLock<String> = LazyLock::new(|| {
        format!(
            "{AUTHENTICATED_VISIBILITY}
            SELECT id FROM visible
            WHERE ($3::integer[] IS NOT NULL AND id = ANY($3))
               OR ($3::integer[] IS NULL AND (NOT $4 OR is_bot OR id = viewer))
            ORDER BY id"
        )
    });
    db.query(SQL.as_str(), &[&actor, &realm, &ids, &partial])
        .await?
        .iter()
        .map(|row| row.try_get(0))
        .collect()
}

#[derive(Serialize)]
pub(super) struct DirectRecipient {
    id: i32,
    full_name: String,
}

pub(super) async fn search_direct_recipients(
    db: &impl GenericClient,
    actor: i32,
    realm: i32,
    name: &str,
) -> Result<Vec<DirectRecipient>, Error> {
    // The native direct-send path currently handles active human members.
    static SQL: LazyLock<String> = LazyLock::new(|| {
        format!(
            "{AUTHENTICATED_VISIBILITY}
            SELECT id, full_name FROM visible
            WHERE NOT deactivated AND viewer_role <> 600 AND role <> 600 AND is_active
              AND NOT is_bot AND NOT is_mirror_dummy
              AND ($3::text = '' OR strpos(lower(full_name), lower($3)) > 0)
            ORDER BY starts_with(lower(full_name), lower($3)) DESC, lower(full_name), id
            LIMIT 30"
        )
    });
    db.query(SQL.as_str(), &[&actor, &realm, &name])
        .await?
        .iter()
        .map(|row| {
            Ok(DirectRecipient {
                id: row.try_get(0)?,
                full_name: row.try_get(1)?,
            })
        })
        .collect()
}

const SPECTATOR_IDS: &str = "
    SELECT ARRAY(
        SELECT u.id
          FROM zulip.zerver_userprofile AS u
         WHERE u.realm_id = realm.id
           AND (($2::integer[] IS NOT NULL AND u.id = ANY($2))
                OR ($2::integer[] IS NULL AND (NOT $3 OR u.is_bot)))
         ORDER BY u.id
    )
      FROM zulip.zerver_realm AS realm
     WHERE realm.id = $1 AND NOT realm.deactivated
       AND realm.enable_spectator_access AND realm.plan_type <> 2
       AND EXISTS (
           SELECT 1 FROM zulip.zerver_stream AS s
            WHERE s.realm_id = realm.id AND s.is_web_public
              AND NOT s.invite_only AND s.history_public_to_subscribers
       )";

/// Return None if the realm has not enabled public spectator access.
/// The caller provides a realm selected by the authenticated host machinery,
/// and separately decides which HTTP alias may call this spectator reader.
pub async fn spectator_ids(
    db: &impl GenericClient,
    realm: i32,
    ids: Option<&[i32]>,
    partial: bool,
    server_public_streams: bool,
) -> Result<Option<Vec<i32>>, Error> {
    if !server_public_streams {
        return Ok(None);
    }
    db.query_opt(SPECTATOR_IDS, &[&realm, &ids, &partial])
        .await?
        .map(|row| row.try_get(0))
        .transpose()
}

const DIRECTORY_SNAPSHOT: &str = "
    WITH RECURSIVE scope AS (
        SELECT r.id AS realm_id, actor.id AS viewer, actor.role,
               policy.usergroup_ptr_id AS access_group, policy.name
          FROM zulip.zerver_realm AS r
          LEFT JOIN zulip.zerver_userprofile AS actor ON actor.id = $1 AND actor.realm_id = r.id AND actor.is_active
          LEFT JOIN zulip.zerver_namedusergroup AS policy
            ON policy.usergroup_ptr_id = r.can_access_all_users_group_id
           AND policy.realm_id = r.id AND policy.is_system_group
           AND policy.name IN ('role:everyone', 'role:members')
         WHERE r.id = $2 AND NOT r.deactivated
           AND (
                ($1::integer IS NOT NULL AND actor.id IS NOT NULL AND policy.name IS NOT NULL)
                OR ($1::integer IS NULL AND $5 AND r.enable_spectator_access AND r.plan_type <> 2
                    AND EXISTS (
                        SELECT 1 FROM zulip.zerver_stream AS s
                         WHERE s.realm_id = r.id AND s.is_web_public
                           AND NOT s.invite_only AND s.history_public_to_subscribers
                    ))
           )
    ), member_groups(id) AS (
        SELECT m.user_group_id
          FROM scope
          JOIN zulip.zerver_usergroupmembership AS m ON scope.viewer = m.user_profile_id AND scope.role = 600
        UNION
        SELECT relation.supergroup_id
          FROM zulip.zerver_groupgroupmembership AS relation
          JOIN member_groups AS g ON g.id = relation.subgroup_id
    ), shared_users(id) AS (
        SELECT DISTINCT sub.user_profile_id
          FROM scope
          JOIN zulip.zerver_subscription AS own ON own.user_profile_id = scope.viewer AND own.active
          JOIN zulip.zerver_recipient AS recipient ON recipient.id = own.recipient_id
          JOIN zulip.zerver_subscription AS sub ON sub.recipient_id = own.recipient_id AND sub.active
         WHERE scope.role = 600 AND (recipient.type = 3 OR (recipient.type = 2 AND sub.is_user_active))
    ), visible AS MATERIALIZED (
        SELECT u.*
          FROM scope JOIN zulip.zerver_userprofile AS u ON u.realm_id = scope.realm_id
          LEFT JOIN shared_users AS shared ON shared.id = u.id
         WHERE (
             ($3::integer[] IS NOT NULL AND u.id = ANY($3))
             OR ($3::integer[] IS NULL AND (NOT $4 OR u.is_bot OR u.id = scope.viewer))
         ) AND (
             scope.viewer IS NULL OR scope.role <> 600 OR u.id = scope.viewer OR u.is_bot
             OR shared.id IS NOT NULL OR scope.name = 'role:everyone'
             OR EXISTS (SELECT 1 FROM member_groups AS g WHERE g.id = scope.access_group)
         )
    ), custom AS (
        SELECT u.id, jsonb_agg(jsonb_build_array(field.id, field.field_type, val.value, val.rendered_value)) AS fields
          FROM visible AS u
          JOIN zulip.zerver_customprofilefieldvalue AS val ON val.user_profile_id = u.id
          JOIN zulip.zerver_customprofilefield AS field ON field.id = val.field_id AND field.realm_id = u.realm_id
         WHERE $6 AND $1::integer IS NOT NULL AND NOT u.is_bot
         GROUP BY u.id
    )
    SELECT u.email, u.id, u.avatar_source, u.avatar_version, u.role,
           u.is_bot, u.full_name, u.timezone, u.is_active,
           to_char(u.date_joined AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI') || '+00:00',
           u.delivery_email, u.is_imported_stub, u.is_deleted, u.bot_type, u.bot_owner_id,
           u.email_address_visibility, COALESCE(scope.role, 0)::smallint, custom.fields::text
      FROM scope
      LEFT JOIN visible AS u ON u.realm_id = scope.realm_id
      LEFT JOIN custom ON custom.id = u.id
     ORDER BY u.id";

#[derive(Clone, Copy)]
pub struct DirectorySelection<'a> {
    pub actor: Option<i32>,
    pub realm: i32,
    pub ids: Option<&'a [i32]>,
    pub partial: bool,
    pub server_public_streams: bool,
    pub include_fields: bool,
    pub client_gravatar: bool,
}

/// PostgreSQL uses one statement snapshot for visibility, card rows and
/// profile fields. A shared connection can serve independent requests
/// without opening a session-level transaction.
pub async fn read_directory(
    db: &impl GenericClient,
    selection: DirectorySelection<'_>,
    policy: &ProfileReadRehearsal,
) -> Result<Option<Vec<ProfileCard>>, ReadError> {
    let DirectorySelection {
        actor,
        realm,
        ids,
        partial,
        server_public_streams,
        include_fields,
        client_gravatar,
    } = selection;
    let rows = db
        .query(
            DIRECTORY_SNAPSHOT,
            &[
                &actor,
                &realm,
                &ids,
                &partial,
                &server_public_streams,
                &include_fields,
            ],
        )
        .await?;
    if rows.is_empty() {
        return Ok(None);
    }
    let include_fields = include_fields && actor.is_some();
    let mut result = Vec::with_capacity(rows.len());
    for row in rows {
        if row.try_get::<_, Option<i32>>(1)?.is_none() {
            continue;
        }
        let fields = if include_fields && !row.try_get::<_, bool>(5)? {
            let raw: Option<&str> = row.try_get(17)?;
            let raw = raw.unwrap_or("[]");
            let parsed: Vec<(i64, i16, String, Option<String>)> =
                serde_json::from_str(raw).map_err(ReadError::MalformedDirectoryFields)?;
            let fields: BTreeMap<_, _> = parsed
                .into_iter()
                .map(|(id, field_type, value, rendered)| {
                    (
                        id,
                        ProfileField {
                            value,
                            rendered_value: matches!(field_type, 1 | 2).then_some(rendered),
                        },
                    )
                })
                .collect();
            Some(fields)
        } else {
            None
        };
        result.push(project_card(
            &row,
            CardPresentation {
                viewer: actor,
                realm,
                client_gravatar,
                aliases: &policy.aliases,
            },
            fields,
            |input| resolve_runtime_avatar(input, policy),
            |email| system_bot(email, &policy.system_bot_emails),
        )?);
    }
    Ok(Some(result))
}

pub(super) async fn own_avatar(
    db: &impl GenericClient,
    id: i32,
    realm: i32,
    policy: &ProfileReadRehearsal,
) -> Result<Option<(String, String)>, ReadError> {
    let Some(row) = db
        .query_opt(
            "SELECT avatar_source, avatar_version, delivery_email FROM zulip.zerver_userprofile
         WHERE id = $1 AND realm_id = $2 AND is_active",
            &[&id, &realm],
        )
        .await?
    else {
        return Ok(None);
    };
    let source = row.try_get("avatar_source")?;
    let version = row.try_get("avatar_version")?;
    let delivery_email = row.try_get("delivery_email")?;
    let input = AvatarInput {
        id,
        realm,
        source,
        version,
        delivery_email,
        may_use_client_gravatar: false,
    };
    let Some(AvatarResult::ServerUrl(small)) = resolve_runtime_avatar(input, policy) else {
        return Err(ReadError::AvatarUnavailable);
    };
    let medium = match avatar_kind(delivery_email, source, &policy.system_bot_emails) {
        AvatarKind::Stored => {
            let base = small
                .strip_suffix(".png")
                .ok_or(ReadError::AvatarUnavailable)?;
            format!("{base}-medium.png")
        }
        AvatarKind::Default
            if policy
                .gravatar_overrides
                .get(&realm)
                .copied()
                .unwrap_or(policy.gravatar_enabled) =>
        {
            gravatar_url(&policy.lowercase.lower(delivery_email), version, Some(500))
        }
        _ => small.clone(),
    };
    Ok(Some((small, medium)))
}

pub(super) async fn system_bots(
    db: &impl GenericClient,
    policy: &ProfileReadRehearsal,
) -> Result<Vec<ProfileCard>, ReadError> {
    let emails: Vec<_> = policy
        .system_bot_emails
        .iter()
        .map(String::as_str)
        .collect();
    let mut result = Vec::new();
    for row in db
        .query(
            r#"SELECT u.email, u.id, u.avatar_source, u.avatar_version, u.role,
                  u.is_bot, u.full_name, u.timezone, u.is_active,
                  to_char(u.date_joined AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI') || '+00:00',
                  u.delivery_email, u.is_imported_stub, u.is_deleted, u.bot_type, NULL::integer,
                  u.email_address_visibility, u.role, u.realm_id
           FROM zulip.zerver_userprofile AS u JOIN zulip.zerver_realm AS r ON r.id = u.realm_id
           WHERE r.string_id = 'zulipinternal' AND u.is_bot
             AND lower(u.email) = ANY($1::text[]) ORDER BY u.id"#,
            &[&emails],
        )
        .await?
    {
        result.push(project_card(
            &row,
            CardPresentation {
                viewer: Some(row.try_get(1)?),
                realm: row.try_get(17)?,
                client_gravatar: false,
                aliases: &policy.aliases,
            },
            None,
            |input| resolve_runtime_avatar(input, policy),
            |email| system_bot(email, &policy.system_bot_emails),
        )?);
    }
    Ok(result)
}

#[derive(Debug, PartialEq, Eq)]
pub enum UserIdsError {
    InvalidJson,
    ExpectedList,
    ExpectedInteger(usize),
}

/// Keep an omitted list distinct from an explicitly empty one. Valid
/// integers outside the PostgreSQL ID range cannot match a row.
pub fn parse_user_ids(raw: Option<&str>) -> Result<Option<Vec<i32>>, UserIdsError> {
    use jiter::JsonValue;
    let Some(raw) = raw else {
        return Ok(None);
    };
    let value = JsonValue::parse(raw.as_bytes(), true).map_err(|_| UserIdsError::InvalidJson)?;
    let JsonValue::Array(items) = value else {
        return Err(UserIdsError::ExpectedList);
    };
    let mut ids = Vec::new();
    for (index, item) in items.iter().enumerate() {
        match item {
            JsonValue::Int(value) => {
                if let Ok(id) = i32::try_from(*value) {
                    ids.push(id);
                }
            }
            JsonValue::BigInt(_) => {}
            _ => return Err(UserIdsError::ExpectedInteger(index)),
        }
    }
    Ok(Some(ids))
}

/// Private pilot settings; callers must opt in explicitly.
pub struct Rehearsal {
    pub presentation: ProfileReadRehearsal,
    pub partial: bool,
    pub server_public_streams: bool,
}

impl Rehearsal {
    /// An owner-private file alongside the existing avatar policy separates
    /// directory public access and partial mode from unrelated profile reads.
    pub fn from_pilot_directory(directory: &std::path::Path) -> std::io::Result<Self> {
        use std::{
            fs,
            io::{self, Read},
        };
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Flags {
            format: u32,
            partial: bool,
            server_public_streams: bool,
        }
        let invalid =
            || io::Error::new(io::ErrorKind::InvalidData, "invalid user directory options");
        let presentation = ProfileReadRehearsal::from_pilot_directory(directory)?;
        let path = directory.join("directory-options.json");
        let meta = fs::symlink_metadata(&path)?;
        if !meta.file_type().is_file() || meta.len() > 4096 {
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
        fs::File::open(path)?.take(4097).read_to_end(&mut bytes)?;
        if bytes.len() > 4096 {
            return Err(invalid());
        }
        let flags: Flags = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        if flags.format != 1 {
            return Err(invalid());
        }
        Ok(Self {
            presentation,
            partial: flags.partial,
            server_public_streams: flags.server_public_streams,
        })
    }
}
