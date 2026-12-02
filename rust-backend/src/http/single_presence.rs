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

/// Selectors already classified by the calling compatibility layer.
/// The email variant takes the public realm email, not the login address.
#[derive(Debug, PartialEq, Eq)]
pub enum SelectedUser<'a> {
    Id(i32),
    VisibleEmail(&'a str),
}

#[derive(Debug, PartialEq, Eq)]
pub enum PathSelector<'a> {
    Selected(SelectedUser<'a>),
    OutOfRangeId,
}

pub struct SelectorPolicy {
    decimal_digits: std::collections::BTreeMap<char, u8>,
    max_integer_digits: usize,
}

impl SelectorPolicy {
    /// The table and integer limit come from the deployment's Python
    /// runtime. ASCII digits are intrinsic and are not required in the table.
    pub fn from_python(
        decimal_digits: std::collections::BTreeMap<char, u8>,
        max_integer_digits: usize,
    ) -> Option<Self> {
        if decimal_digits
            .iter()
            .any(|(ch, digit)| ch.is_ascii() || *digit > 9)
        {
            return None;
        }
        Some(Self {
            decimal_digits,
            max_integer_digits,
        })
    }

    pub fn classify<'a>(&self, raw: &'a str) -> PathSelector<'a> {
        let email = || {
            PathSelector::Selected(SelectedUser::VisibleEmail(raw.trim_matches(|ch: char| {
                ch.is_whitespace() || ('\u{001c}'..='\u{001f}').contains(&ch)
            })))
        };
        let number = raw.trim_matches(char::is_whitespace);
        let (negative, body) = if let Some(rest) = number.strip_prefix('-') {
            (true, rest)
        } else {
            (false, number.strip_prefix('+').unwrap_or(number))
        };
        let mut magnitude = Some(0u32);
        let mut previous_digit = false;
        let mut digits = 0usize;
        for ch in body.chars() {
            if ch == '_' && previous_digit {
                previous_digit = false;
                continue;
            }
            let digit = ch
                .to_digit(10)
                .or_else(|| self.decimal_digits.get(&ch).copied().map(u32::from));
            let Some(digit) = digit else { return email() };
            digits += 1;
            if self.max_integer_digits != 0 && digits > self.max_integer_digits {
                return email();
            }
            previous_digit = true;
            magnitude = magnitude.and_then(|m| m.checked_mul(10)?.checked_add(digit));
        }
        if !previous_digit {
            return email();
        }
        let id = magnitude.and_then(|n| {
            i32::try_from(if negative {
                -i64::from(n)
            } else {
                i64::from(n)
            })
            .ok()
        });
        id.map_or(PathSelector::OutOfRangeId, |id| {
            PathSelector::Selected(SelectedUser::Id(id))
        })
    }
}

pub enum ReadOutcome {
    Unknown,
    Bot,
    Restricted,
    NoPresence,
    Unsupported,
    Present(PresenceRow),
}

const ROW_SQL: &str = concat!(
    "WITH RECURSIVE actor AS (
        SELECT id, realm_id, role FROM zulip.zerver_userprofile
        WHERE id = $1 AND realm_id = $2 AND is_active
    ), member_groups(id) AS (
        SELECT m.user_group_id FROM zulip.zerver_usergroupmembership AS m
        JOIN actor ON actor.id = m.user_profile_id WHERE $5 AND actor.role = 600
        UNION
        SELECT m.supergroup_id FROM zulip.zerver_groupgroupmembership AS m
        JOIN member_groups AS g ON g.id = m.subgroup_id
    ), target AS (
        SELECT u.id, u.date_joined, CASE
          WHEN u.bot_type IS NOT NULL THEN 'bot'
          WHEN NOT $5 OR u.id = actor.id OR u.is_bot OR actor.role <> 600 THEN 'allowed'
          WHEN policy.usergroup_ptr_id IS NULL THEN 'unsupported'
          WHEN policy.name = 'role:everyone' OR EXISTS (
              SELECT 1 FROM member_groups AS g WHERE g.id = policy.usergroup_ptr_id
          ) OR ",
    crate::draft_recipients::shares_recipient!(),
    " THEN 'allowed'
          ELSE 'restricted'
        END AS outcome
        FROM zulip.zerver_userprofile AS u CROSS JOIN actor
        JOIN zulip.zerver_realm AS realm ON realm.id = actor.realm_id
        LEFT JOIN zulip.zerver_namedusergroup AS policy
          ON policy.usergroup_ptr_id = realm.can_access_all_users_group_id
          AND policy.realm_id = realm.id AND policy.is_system_group
          AND policy.name IN ('role:everyone', 'role:members')
        WHERE u.is_active AND u.realm_id = actor.realm_id
          AND (u.id = $3::integer OR UPPER(u.email::text) = UPPER($4::text))
    )
    SELECT outcome, p.user_profile_id IS NOT NULL AS has_presence,
           CASE WHEN p.user_profile_id IS NOT NULL AND isfinite(target.date_joined)
             THEN (EXTRACT(EPOCH FROM target.date_joined) * 1000000)::bigint END AS joined_us,
           CASE WHEN isfinite(p.last_active_time)
             THEN (EXTRACT(EPOCH FROM p.last_active_time) * 1000000)::bigint END AS active_us,
           CASE WHEN isfinite(p.last_connected_time)
             THEN (EXTRACT(EPOCH FROM p.last_connected_time) * 1000000)::bigint END AS connected_us,
           COALESCE(NOT isfinite(p.last_active_time), false)
               OR COALESCE(NOT isfinite(p.last_connected_time), false) AS unsupported_time
      FROM target LEFT JOIN zulip.zerver_userpresence AS p
        ON target.outcome = 'allowed' AND p.user_profile_id = target.id"
);

pub async fn read(
    database: &impl tokio_postgres::GenericClient,
    viewer: i32,
    realm: i32,
    user: SelectedUser<'_>,
    presence_group_limits: bool,
) -> Result<ReadOutcome, tokio_postgres::Error> {
    let (id, email) = match user {
        SelectedUser::Id(id) => (Some(id), None),
        SelectedUser::VisibleEmail(email) => (None, Some(email)),
    };
    let Some(row) = database
        .query_opt(
            ROW_SQL,
            &[&viewer, &realm, &id, &email, &presence_group_limits],
        )
        .await?
    else {
        return Ok(ReadOutcome::Unknown);
    };
    Ok(match row.try_get::<_, &str>("outcome")? {
        "bot" => ReadOutcome::Bot,
        "restricted" => ReadOutcome::Restricted,
        "allowed" if !row.try_get::<_, bool>("has_presence")? => ReadOutcome::NoPresence,
        "allowed" if !row.try_get::<_, bool>("unsupported_time")? => {
            if let Some(joined_us) = row.try_get::<_, Option<i64>>("joined_us")? {
                ReadOutcome::Present(PresenceRow {
                    last_active_us: row.try_get("active_us")?,
                    last_connected_us: row.try_get("connected_us")?,
                    joined_us,
                })
            } else {
                ReadOutcome::Unsupported
            }
        }
        _ => ReadOutcome::Unsupported,
    })
}

/// Settings for the explicitly enabled single-presence HTTP pilot.
pub struct PresenceRehearsal {
    pub selectors: SelectorPolicy,
    pub group_limits: bool,
    pub offset_seconds: i64,
    pub offline_threshold_seconds: i64,
    pub clock: fn() -> std::time::SystemTime,
}

pub const PATH: &str = "/api/v1/users/{id_or_email}/presence";
pub const SESSION_PATH: &str = "/json/users/{id_or_email}/presence";

impl PresenceRehearsal {
    /// Read trusted startup settings rather than inferring a visibility policy.
    pub fn from_file(path: &std::path::Path) -> std::io::Result<Self> {
        use std::{
            fs,
            io::{self, Read},
        };
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Config {
            format: u32,
            decimal_digits: std::collections::BTreeMap<char, u8>,
            max_integer_digits: usize,
            group_limits: bool,
            offset_seconds: i64,
            offline_threshold_seconds: i64,
        }
        let invalid =
            || io::Error::new(io::ErrorKind::InvalidData, "invalid presence pilot config");
        let meta = fs::symlink_metadata(path)?;
        if !path.is_absolute() || !meta.file_type().is_file() || meta.len() > 65_536 {
            return Err(invalid());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o077 != 0 {
                return Err(invalid());
            }
        }
        let mut contents = Vec::new();
        fs::File::open(path)?
            .take(65_537)
            .read_to_end(&mut contents)?;
        if contents.len() > 65_536 {
            return Err(invalid());
        }
        let input: Config = serde_json::from_slice(&contents).map_err(|_| invalid())?;
        if input.format != 1
            || input.decimal_digits.is_empty()
            || timing_offset_unsupported(input.offset_seconds)
        {
            return Err(invalid());
        }
        Ok(Self {
            selectors: SelectorPolicy::from_python(input.decimal_digits, input.max_integer_digits)
                .ok_or_else(invalid)?,
            group_limits: input.group_limits,
            offset_seconds: input.offset_seconds,
            offline_threshold_seconds: input.offline_threshold_seconds,
            clock: std::time::SystemTime::now,
        })
    }
}

fn timing_offset_unsupported(offset: i64) -> bool {
    !(-1_000_000..=1_000_000).contains(&offset)
}
