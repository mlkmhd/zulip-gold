//! Representation only. The caller must select one authorized presence row.

use serde::Serialize;

use crate::presence::{SinglePresence, UtcInstant};

pub struct PresenceRow {
    pub last_active_us: Option<i64>,
    pub last_connected_us: Option<i64>,
    pub joined_us: i64,
}

pub struct Timing {
    pub offset_seconds: i64,
    pub offline_threshold_seconds: i64,
    pub checked_at_seconds: i64,
    pub server_timestamp: f64,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    Active,
    Idle,
    Offline,
}

#[derive(Clone, Copy, Serialize)]
struct Legacy {
    status: Status,
    timestamp: i64,
}

#[derive(Serialize)]
struct WirePresence {
    active_timestamp: i64,
    idle_timestamp: i64,
    aggregated: Legacy,
    website: Legacy,
}

#[derive(Serialize)]
pub struct Payload {
    presence: WirePresence,
    server_timestamp: f64,
}

pub fn project(row: &PresenceRow, timing: &Timing) -> Option<Payload> {
    if !timing.server_timestamp.is_finite() {
        return None;
    }
    let active = UtcInstant::from_epoch_microseconds(row.last_active_us.unwrap_or(row.joined_us))?;
    let connected =
        UtcInstant::from_epoch_microseconds(row.last_connected_us.unwrap_or(row.joined_us))?;
    let p = SinglePresence::new(active, connected, timing.offset_seconds)?;
    let website = Legacy {
        status: if p.legacy.is_active {
            Status::Active
        } else {
            Status::Idle
        },
        timestamp: p.legacy.timestamp,
    };
    let aggregated = Legacy {
        status: if p.is_offline(timing.checked_at_seconds, timing.offline_threshold_seconds) {
            Status::Offline
        } else {
            website.status
        },
        ..website
    };
    Some(Payload {
        presence: WirePresence {
            active_timestamp: p.active_timestamp,
            idle_timestamp: p.idle_timestamp,
            aggregated,
            website,
        },
        server_timestamp: timing.server_timestamp,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projection_keeps_wire_order_and_only_aggregate_becomes_offline() {
        let timing = Timing {
            offset_seconds: 70,
            offline_threshold_seconds: 100,
            checked_at_seconds: 221,
            server_timestamp: 221.25,
        };
        let row = PresenceRow {
            last_active_us: None,
            last_connected_us: Some(120_000_000),
            joined_us: 0,
        };
        assert_eq!(
            serde_json::to_string(&project(&row, &timing).unwrap()).unwrap(),
            r#"{"presence":{"active_timestamp":0,"idle_timestamp":120,"aggregated":{"status":"offline","timestamp":120},"website":{"status":"idle","timestamp":120}},"server_timestamp":221.25}"#
        );
        assert!(
            project(
                &row,
                &Timing {
                    server_timestamp: f64::NAN,
                    ..timing
                }
            )
            .is_none()
        );
    }
}
