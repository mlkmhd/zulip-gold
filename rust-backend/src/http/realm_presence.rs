//! Legacy and cursor-based realm presence snapshots for an authenticated viewer.

use std::{collections::BTreeMap, time::UNIX_EPOCH};

use serde::Serialize;
use tokio_postgres::GenericClient;

use crate::presence::{UtcInstant, legacy_presence};

const DAY_US: i64 = 24 * 60 * 60 * 1_000_000;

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
    presences: BTreeMap<String, UserPresence>,
    server_timestamp: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    presence_last_update_id: Option<i64>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum UserPresence {
    Legacy(Entry),
    Slim {
        active_timestamp: i64,
        idle_timestamp: i64,
    },
}

#[derive(Clone, Copy, Default)]
pub(super) struct Selection {
    pub slim: bool,
    pub cursor: Option<i64>,
    pub history_days: Option<i32>,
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

impl Timing {
    pub(super) fn now(offset_seconds: i64) -> Option<Self> {
        let sampled = UNIX_EPOCH.elapsed().ok()?;
        Some(Self {
            sampled_at_us: i64::try_from(sampled.as_micros()).ok()?,
            offset_seconds,
            server_timestamp: sampled.as_secs_f64(),
        })
    }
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
        WHERE NOT realm.deactivated
    ), visible_rows AS (
        SELECT u.id, u.email, u.date_joined, p.last_active_time, p.last_connected_time,
               p.last_update_id
        FROM scope
        JOIN zulip.zerver_userpresence AS p ON p.realm_id = scope.realm_id
        JOIN zulip.zerver_userprofile AS u ON u.id = p.user_profile_id
            AND u.realm_id = scope.realm_id AND u.is_active AND NOT u.is_bot
        WHERE NOT scope.unsupported AND $6
          AND ($5::bigint IS NULL OR p.last_update_id > $5)
          AND ($5 > 0 OR p.last_connected_time >= TIMESTAMPTZ 'epoch'
              + ($3::bigint / 1000000) * interval '1 second'
              + ($3::bigint % 1000000) * interval '1 microsecond')
          AND (scope.all_visible OR u.id = scope.id OR EXISTS (
              SELECT 1 FROM zulip.zerver_subscription AS own
              JOIN zulip.zerver_subscription AS other USING (recipient_id)
              JOIN zulip.zerver_recipient AS recipient ON recipient.id = own.recipient_id
              WHERE own.user_profile_id = scope.id AND own.active
                AND other.user_profile_id = u.id AND other.active AND other.is_user_active
                AND recipient.type IN (2, 3)
          ))
    )
    SELECT scope.unsupported, v.id, v.email, v.last_update_id,
      CASE WHEN isfinite(COALESCE(v.last_active_time, v.date_joined))
        THEN (EXTRACT(EPOCH FROM COALESCE(v.last_active_time, v.date_joined)) * 1000000)::bigint END AS active_us,
      CASE WHEN isfinite(COALESCE(v.last_connected_time, v.date_joined))
        THEN (EXTRACT(EPOCH FROM COALESCE(v.last_connected_time, v.date_joined)) * 1000000)::bigint END AS connected_us
    FROM scope LEFT JOIN visible_rows AS v ON TRUE";

pub async fn read(
    database: &impl GenericClient,
    viewer: i32,
    realm: i32,
    group_limits: bool,
    timing: &Timing,
) -> Result<ReadOutcome, tokio_postgres::Error> {
    read_selected(database, viewer, realm, group_limits, timing, None).await
}

pub(super) async fn poll(
    database: &impl GenericClient,
    viewer: i32,
    realm: i32,
    group_limits: bool,
    timing: &Timing,
    selection: Selection,
) -> Result<ReadOutcome, tokio_postgres::Error> {
    read_selected(
        database,
        viewer,
        realm,
        group_limits,
        timing,
        Some(selection),
    )
    .await
}

async fn read_selected(
    database: &impl GenericClient,
    viewer: i32,
    realm: i32,
    group_limits: bool,
    timing: &Timing,
    selection: Option<Selection>,
) -> Result<ReadOutcome, tokio_postgres::Error> {
    let include_cursor = selection.is_some();
    let selection = selection.unwrap_or_default();
    let history_days = selection.history_days.unwrap_or(14);
    let Some(cutoff) = i64::from(history_days)
        .checked_mul(DAY_US)
        .and_then(|window| timing.sampled_at_us.checked_sub(window))
    else {
        return Ok(ReadOutcome::Unsupported);
    };
    if !timing.server_timestamp.is_finite() {
        return Ok(ReadOutcome::Unsupported);
    }
    let rows = database
        .query(
            SQL,
            &[
                &viewer,
                &realm,
                &cutoff,
                &group_limits,
                &selection.cursor,
                &(history_days != 0),
            ],
        )
        .await?;
    let Some(scope) = rows.first() else {
        return Ok(ReadOutcome::UnknownViewer);
    };
    if scope.try_get::<_, bool>("unsupported")? {
        return Ok(ReadOutcome::Unsupported);
    }
    let mut presences = BTreeMap::new();
    let mut latest = None;
    for row in rows {
        let Some(id) = row.try_get::<_, Option<i32>>("id")? else {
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
        let update_id: i64 = row.try_get("last_update_id")?;
        latest = Some(latest.map_or(update_id, |latest: i64| latest.max(update_id)));
        let (key, entry) = if selection.slim {
            (
                id.to_string(),
                UserPresence::Slim {
                    active_timestamp: active.timestamp(),
                    idle_timestamp: connected.timestamp(),
                },
            )
        } else {
            let Some(legacy) = legacy_presence(active, connected, timing.offset_seconds) else {
                return Ok(ReadOutcome::Unsupported);
            };
            let data = Legacy {
                client: "website",
                status: if legacy.is_active { "active" } else { "idle" },
                timestamp: legacy.timestamp,
            };
            (
                row.try_get("email")?,
                UserPresence::Legacy(Entry {
                    aggregated: data,
                    website: Website {
                        legacy: data,
                        pushable: false,
                    },
                }),
            )
        };
        presences.insert(key, entry);
    }
    Ok(ReadOutcome::Present(Payload {
        presences,
        server_timestamp: timing.server_timestamp,
        presence_last_update_id: include_cursor.then(|| latest.or(selection.cursor).unwrap_or(-1)),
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
