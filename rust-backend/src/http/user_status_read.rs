//! The authenticated status projection on both read-only API surfaces.

use serde_json::{Map, Value};
use tokio_postgres::{Client, Error, Row};

use super::visible_target::visible_target_ctes;
use crate::{draft_recipients::shares_recipient, user_status::UserStatus};

pub(super) const PATH: &str = "/api/v1/users/{id}/status";
pub(super) const SESSION_PATH: &str = "/json/users/{id}/status";

// Match access_user_by_id before projecting status: same realm, human
// target, active target, then Django's Everyone/Members visibility and
// common recipient rules. Status fields are joined only for visible users.
const USER_STATUS_READ_SQL: &str = concat!(
    visible_target_ctes!(
        " WHERE actor.role = 600",
        "",
        "AND u.id = $3 AND NOT u.is_bot"
    ),
    "     SELECT target.visibility, target.presence_enabled,
            status.status_text, status.emoji_name, status.emoji_code, status.reaction_type
     FROM target LEFT JOIN zulip.zerver_userstatus AS status
       ON target.visibility = 'visible' AND status.user_profile_id = target.id"
);

const USER_STATUS_SNAPSHOT_SQL: &str = concat!(
    visible_target_ctes!(" WHERE actor.role = 600", "", "AND u.is_active"),
    "SELECT target.id, target.presence_enabled, status.status_text,
            status.emoji_name, status.emoji_code, status.reaction_type
     FROM target JOIN zulip.zerver_userstatus AS status ON status.user_profile_id = target.id
     WHERE target.visibility = 'visible'
       AND NOT (target.presence_enabled AND status.status_text = '' AND status.emoji_name = ''
                AND status.emoji_code = '' AND status.reaction_type = 'unicode_emoji')"
);

pub(super) enum ReadOutcome {
    NotFound,
    Deactivated,
    Restricted,
    Visible(Map<String, Value>),
}

pub(super) async fn read(
    database: &Client,
    viewer: i32,
    realm: i32,
    user: i32,
) -> Result<ReadOutcome, Error> {
    let Some(row) = database
        .query_opt(USER_STATUS_READ_SQL, &[&viewer, &realm, &user])
        .await?
    else {
        return Ok(ReadOutcome::NotFound);
    };
    match row.try_get::<_, &str>("visibility")? {
        "deactivated" => return Ok(ReadOutcome::Deactivated),
        "visible" => {}
        _ => return Ok(ReadOutcome::Restricted),
    }
    let status = match row.try_get::<_, Option<&str>>("status_text")? {
        None => Map::new(),
        Some(text) => format_status(&row, text)?,
    };
    Ok(ReadOutcome::Visible(status))
}

pub(super) async fn snapshot(database: &Client, viewer: i32, realm: i32) -> Result<Value, Error> {
    let mut statuses = Map::new();
    for row in database
        .query(USER_STATUS_SNAPSHOT_SQL, &[&viewer, &realm])
        .await?
    {
        let user: i32 = row.try_get("id")?;
        let status = format_status(&row, row.try_get("status_text")?)?;
        statuses.insert(user.to_string(), Value::Object(status));
    }
    Ok(Value::Object(statuses))
}

fn format_status(row: &Row, text: &str) -> Result<Map<String, Value>, Error> {
    let value = UserStatus::from_row(
        row.try_get("presence_enabled")?,
        text,
        row.try_get("emoji_name")?,
        row.try_get("emoji_code")?,
        row.try_get("reaction_type")?,
    );
    let mut status = Map::new();
    if value.away {
        status.insert("away".into(), true.into());
    }
    if let Some(text) = value.text {
        status.insert("status_text".into(), text.into());
    }
    if let Some(emoji) = value.emoji {
        status.insert("emoji_name".into(), emoji.name.into());
        status.insert("emoji_code".into(), emoji.code.into());
        status.insert("reaction_type".into(), emoji.reaction_type.into());
    }
    Ok(status)
}
