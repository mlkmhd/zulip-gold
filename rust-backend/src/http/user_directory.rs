//! Independently select the visible IDs for the authenticated directory.

use std::collections::BTreeMap;

use tokio_postgres::{Error, GenericClient, Transaction};

use super::{
    own_profile::ProfileReadRehearsal,
    own_profile_presentation::system_bot,
    peer_profile_card::{
        CardPresentation, ProfileCard, ProfileField, ReadError, project_card,
        resolve_runtime_avatar,
    },
};

const AUTHENTICATED_IDS: &str = "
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
    )
    SELECT u.id
      FROM zulip.zerver_userprofile AS u
      JOIN actor ON actor.realm_id = u.realm_id
      JOIN zulip.zerver_realm AS realm ON realm.id = actor.realm_id
      JOIN zulip.zerver_namedusergroup AS policy
        ON policy.usergroup_ptr_id = realm.can_access_all_users_group_id
       AND policy.realm_id = realm.id AND policy.is_system_group
       AND policy.name IN ('role:everyone', 'role:members')
      LEFT JOIN shared_users AS shared ON shared.id = u.id
     WHERE (
        ($3::integer[] IS NOT NULL AND u.id = ANY($3))
        OR ($3::integer[] IS NULL AND (NOT $4 OR u.is_bot OR u.id = actor.id))
     ) AND (
        actor.role <> 600 OR u.id = actor.id OR u.is_bot OR shared.id IS NOT NULL
        OR policy.name = 'role:everyone'
        OR EXISTS (SELECT 1 FROM member_groups AS g WHERE g.id = policy.usergroup_ptr_id)
     )
     ORDER BY u.id";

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
    db.query(AUTHENTICATED_IDS, &[&actor, &realm, &ids, &partial])
        .await?
        .iter()
        .map(|row| row.try_get(0))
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

const DIRECTORY_ROWS: &str = "
    SELECT u.email, u.id, u.avatar_source, u.avatar_version, u.role,
           u.is_bot, u.full_name, u.timezone, u.is_active,
           to_char(u.date_joined AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI') || '+00:00',
           u.delivery_email, u.is_imported_stub, u.is_deleted, u.bot_type, u.bot_owner_id,
           u.email_address_visibility, COALESCE(actor.role, 0)::smallint
      FROM zulip.zerver_userprofile AS u
      LEFT JOIN zulip.zerver_userprofile AS actor ON actor.id = $1 AND actor.realm_id = $2
     WHERE u.realm_id = $2 AND u.id = ANY($3)
     ORDER BY u.id";

const DIRECTORY_FIELDS: &str = "
    SELECT val.user_profile_id, field.id, field.field_type, val.value, val.rendered_value
      FROM zulip.zerver_customprofilefieldvalue AS val
      JOIN zulip.zerver_customprofilefield AS field ON field.id = val.field_id
      JOIN zulip.zerver_userprofile AS target ON target.id = val.user_profile_id AND NOT target.is_bot
     WHERE val.user_profile_id = ANY($1) AND field.realm_id = $2";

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

/// Use a single read-only repeatable-read transaction for visibility and
/// profile data so a membership update cannot split their snapshots.
pub async fn read_directory(
    db: &Transaction<'_>,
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
    let visible = match actor {
        Some(actor) => authenticated_ids(db, actor, realm, ids, partial).await?,
        None => match spectator_ids(db, realm, ids, partial, server_public_streams).await? {
            Some(ids) => ids,
            None => return Ok(None),
        },
    };
    if visible.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let include_fields = include_fields && actor.is_some();
    let mut fields_by_user = BTreeMap::<i32, BTreeMap<i64, ProfileField>>::new();
    if include_fields {
        for field in db.query(DIRECTORY_FIELDS, &[&visible, &realm]).await? {
            let field_type: i16 = field.try_get(2)?;
            let value = ProfileField {
                value: field.try_get(3)?,
                rendered_value: if matches!(field_type, 1 | 2) {
                    Some(field.try_get(4)?)
                } else {
                    None
                },
            };
            fields_by_user
                .entry(field.try_get(0)?)
                .or_default()
                .insert(field.try_get(1)?, value);
        }
    }
    let mut result = Vec::with_capacity(visible.len());
    for row in db
        .query(DIRECTORY_ROWS, &[&actor, &realm, &visible])
        .await?
    {
        let fields = if include_fields && !row.try_get::<_, bool>(5)? {
            Some(
                fields_by_user
                    .remove(&row.try_get::<_, i32>(1)?)
                    .unwrap_or_default(),
            )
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
