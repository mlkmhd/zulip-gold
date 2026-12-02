//! Independently select the visible IDs for the authenticated directory.

use tokio_postgres::{Error, GenericClient};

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
