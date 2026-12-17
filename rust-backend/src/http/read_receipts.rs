//! Read receipts authorised against a single live database snapshot.

use std::sync::LazyLock;

use tokio_postgres::{Client, Error};

use super::message_access::VISIBLE_MESSAGE;

pub(super) const PATH: &str = "/api/v1/messages/{id}/read_receipts";
pub(super) const SESSION_PATH: &str = "/json/messages/{id}/read_receipts";

// UserMessage.flags.read = 1.
const READERS: &str = "
    SELECT CASE WHEN v.enable_read_receipts THEN ARRAY(
        SELECT um.user_profile_id FROM zulip.zerver_usermessage AS um
        JOIN zulip.zerver_userprofile AS reader ON reader.id = um.user_profile_id
        WHERE um.message_id = v.id AND reader.is_active AND reader.send_read_receipts
          AND (um.flags & 1) <> 0 AND um.user_profile_id <> v.sender_id
          AND NOT EXISTS (
              SELECT 1 FROM zulip.zerver_muteduser AS mute
              WHERE (mute.user_profile_id = v.viewer_id AND mute.muted_user_id = reader.id)
                 OR (mute.user_profile_id = reader.id AND mute.muted_user_id = v.viewer_id)
          )
        ORDER BY um.user_profile_id
    ) END
    FROM visible AS v
";

pub(super) enum Outcome {
    NoMessage,
    Disabled,
    Visible(Vec<i32>),
}

pub(super) async fn read(
    database: &Client,
    viewer_id: i32,
    realm_id: i32,
    message_id: i64,
) -> Result<Outcome, Error> {
    static SQL: LazyLock<String> = LazyLock::new(|| format!("{VISIBLE_MESSAGE}{READERS}"));
    let Some(row) = database
        .query_opt(SQL.as_str(), &[&viewer_id, &realm_id, &message_id])
        .await?
    else {
        return Ok(Outcome::NoMessage);
    };
    Ok(match row.try_get(0)? {
        Some(users) => Outcome::Visible(users),
        None => Outcome::Disabled,
    })
}
