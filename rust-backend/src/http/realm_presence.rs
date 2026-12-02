//! Unrouted legacy realm snapshot for an already authenticated realm viewer.

use std::collections::BTreeMap;

use serde::Serialize;
use tokio_postgres::GenericClient;

use crate::presence::{UtcInstant, legacy_presence};

const TWO_WEEKS_US: i64 = 14 * 24 * 60 * 60 * 1_000_000;

#[derive(Clone, Copy, Serialize)]
struct Legacy {
    client: &'static str,
    status: &'static str,
    timestamp: i64,
}

#[derive(Serialize)]
struct Website {
    #[serde(flatten)]
    legacy: Legacy,
    pushable: bool,
}

#[derive(Serialize)]
struct Entry {
    aggregated: Legacy,
    website: Website,
}

#[derive(Serialize)]
pub struct Payload {
    presences: BTreeMap<String, Entry>,
    server_timestamp: f64,
}

pub enum ReadOutcome {
    UnknownViewer,
    Unsupported,
    Present(Payload),
}

pub struct Timing {
    pub sampled_at_us: i64,
    pub offset_seconds: i64,
    pub server_timestamp: f64,
}

const SQL: &str = "
    WITH RECURSIVE actor AS (
        SELECT id, realm_id, role FROM zulip.zerver_userprofile
        WHERE id = $1 AND realm_id = $2 AND is_active
    ), member_groups(id) AS (
        SELECT m.user_group_id FROM zulip.zerver_usergroupmembership AS m
        JOIN actor ON actor.id = m.user_profile_id WHERE $4 AND actor.role = 600
        UNION
        SELECT g.supergroup_id FROM zulip.zerver_groupgroupmembership AS g
        JOIN member_groups AS m ON m.id = g.subgroup_id
    ), scope AS (
        SELECT actor.id, actor.realm_id,
            NOT $4 OR actor.role <> 600 OR policy.name = 'role:everyone' OR EXISTS (
                SELECT 1 FROM member_groups AS m WHERE m.id = policy.usergroup_ptr_id
            ) AS all_visible,
            $4 AND actor.role = 600 AND policy.usergroup_ptr_id IS NULL AS unsupported
        FROM actor JOIN zulip.zerver_realm AS realm ON actor.realm_id = realm.id
        LEFT JOIN zulip.zerver_namedusergroup AS policy
          ON policy.usergroup_ptr_id = realm.can_access_all_users_group_id
          AND policy.realm_id = realm.id AND policy.is_system_group
          AND policy.name IN ('role:everyone', 'role:members')
    ), visible_rows AS (
        SELECT u.email, u.date_joined, p.last_active_time, p.last_connected_time
        FROM scope
        JOIN zulip.zerver_userpresence AS p ON p.realm_id = scope.realm_id
        JOIN zulip.zerver_userprofile AS u ON u.id = p.user_profile_id
            AND u.realm_id = scope.realm_id AND u.is_active AND NOT u.is_bot
        WHERE NOT scope.unsupported
          AND p.last_connected_time >= TIMESTAMPTZ 'epoch'
              + ($3::bigint / 1000000) * interval '1 second'
              + ($3::bigint % 1000000) * interval '1 microsecond'
          AND (scope.all_visible OR u.id = scope.id OR EXISTS (
              SELECT 1 FROM zulip.zerver_subscription AS own
              JOIN zulip.zerver_subscription AS other USING (recipient_id)
              JOIN zulip.zerver_recipient AS recipient ON recipient.id = own.recipient_id
              WHERE own.user_profile_id = scope.id AND own.active
                AND other.user_profile_id = u.id AND other.active AND other.is_user_active
                AND recipient.type IN (2, 3)
          ))
    )
    SELECT scope.unsupported, v.email,
      CASE WHEN isfinite(COALESCE(v.last_active_time, v.date_joined))
        THEN (EXTRACT(EPOCH FROM COALESCE(v.last_active_time, v.date_joined)) * 1000000)::bigint END AS active_us,
      CASE WHEN isfinite(v.last_connected_time)
        THEN (EXTRACT(EPOCH FROM v.last_connected_time) * 1000000)::bigint END AS connected_us
    FROM scope LEFT JOIN visible_rows AS v ON TRUE";

pub async fn read(
    database: &impl GenericClient,
    viewer: i32,
    realm: i32,
    group_limits: bool,
    timing: &Timing,
) -> Result<ReadOutcome, tokio_postgres::Error> {
    let Some(cutoff) = timing.sampled_at_us.checked_sub(TWO_WEEKS_US) else {
        return Ok(ReadOutcome::Unsupported);
    };
    if !timing.server_timestamp.is_finite() {
        return Ok(ReadOutcome::Unsupported);
    }
    let rows = database
        .query(SQL, &[&viewer, &realm, &cutoff, &group_limits])
        .await?;
    if rows.is_empty() {
        return Ok(ReadOutcome::UnknownViewer);
    }
    let mut presences = BTreeMap::new();
    for row in rows {
        if row.try_get::<_, bool>("unsupported")? {
            return Ok(ReadOutcome::Unsupported);
        }
        let Some(email) = row.try_get::<_, Option<String>>("email")? else {
            continue;
        };
        let (Some(active), Some(connected)) = (
            row.try_get::<_, Option<i64>>("active_us")?
                .and_then(UtcInstant::from_epoch_microseconds),
            row.try_get::<_, Option<i64>>("connected_us")?
                .and_then(UtcInstant::from_epoch_microseconds),
        ) else {
            return Ok(ReadOutcome::Unsupported);
        };
        let Some(legacy) = legacy_presence(active, connected, timing.offset_seconds) else {
            return Ok(ReadOutcome::Unsupported);
        };
        let data = Legacy {
            client: "website",
            status: if legacy.is_active { "active" } else { "idle" },
            timestamp: legacy.timestamp,
        };
        presences.insert(
            email,
            Entry {
                aggregated: data,
                website: Website {
                    legacy: data,
                    pushable: false,
                },
            },
        );
    }
    Ok(ReadOutcome::Present(Payload {
        presences,
        server_timestamp: timing.server_timestamp,
    }))
}

pub const PATH: &str = "/api/v1/realm/presence";
pub const SESSION_PATH: &str = "/json/realm/presence";

/// Private opt-in config, separate from the single-user route.
pub struct Rehearsal {
    pub group_limits: bool,
    pub offset_seconds: i64,
    pub clock: fn() -> std::time::SystemTime,
}
