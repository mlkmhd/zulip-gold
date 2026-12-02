//! Select a versioned icon after applying the existing channel access gate.

use super::channel_metadata::channel_metadata_visible;
use tokio_postgres::{Error, GenericClient};

const AUTHENTICATED_ICON: &str = concat!(
    "WITH RECURSIVE actor AS (
        SELECT id, realm_id, role FROM zulip.zerver_userprofile
         WHERE id = $1 AND realm_id = $2 AND is_active
    ), member_groups(id) AS (
        SELECT m.user_group_id FROM zulip.zerver_usergroupmembership AS m
          JOIN actor ON actor.id = m.user_profile_id AND actor.role <> 600
        UNION
        SELECT relation.supergroup_id FROM zulip.zerver_groupgroupmembership AS relation
          JOIN member_groups AS g ON g.id = relation.subgroup_id
    )
    SELECT s.icon_key::text
      FROM zulip.zerver_stream AS s CROSS JOIN actor
     WHERE s.realm_id = actor.realm_id AND s.id = $3 AND ",
    channel_metadata_visible!()
);

#[derive(Debug, PartialEq, Eq)]
pub enum Selection {
    InvalidChannel,
    AuthenticationRequired,
    NotFound,
    Selected { key: String, path: String },
}

/// Metadata access also covers an archived channel the actor can see.
/// Missing and inaccessible channels do not reveal an icon key.
pub async fn read_authenticated_icon(
    db: &impl GenericClient,
    actor: i32,
    realm: i32,
    channel: i64,
    version: Option<&str>,
) -> Result<Selection, Error> {
    let Some(row) = db
        .query_opt(AUTHENTICATED_ICON, &[&actor, &realm, &channel])
        .await?
    else {
        return Ok(Selection::InvalidChannel);
    };
    Ok(select_key(row.try_get(0)?, realm, channel, version))
}

fn select_key(key: Option<String>, realm: i32, channel: i64, version: Option<&str>) -> Selection {
    let Some(key) = key else {
        return Selection::NotFound;
    };
    if version.is_some_and(|version| version != key) {
        return Selection::NotFound;
    }
    let path = format!("channel-icons/{realm}/{channel}/{key}.png");
    Selection::Selected { key, path }
}

const SPECTATOR_ICON: &str = "
    SELECT s.id, s.icon_key::text
      FROM zulip.zerver_realm AS r
      LEFT JOIN zulip.zerver_stream AS s ON s.realm_id = r.id AND s.id = $2 AND s.is_web_public
     WHERE r.id = $1 AND NOT r.deactivated AND r.enable_spectator_access AND r.plan_type <> 2";

/// Only the anonymous browser alias uses this gate. A valid public channel
/// can have a missing or stale icon, distinct from an ineligible channel.
pub async fn read_spectator_icon(
    db: &impl GenericClient,
    realm: i32,
    channel: i64,
    version: Option<&str>,
    server_public_streams: bool,
) -> Result<Selection, Error> {
    if !server_public_streams {
        return Ok(Selection::AuthenticationRequired);
    }
    let Some(row) = db.query_opt(SPECTATOR_ICON, &[&realm, &channel]).await? else {
        return Ok(Selection::AuthenticationRequired);
    };
    if row.try_get::<_, Option<i64>>(0)?.is_none() {
        return Ok(Selection::InvalidChannel);
    }
    Ok(select_key(row.try_get(1)?, realm, channel, version))
}
