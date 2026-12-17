use std::time::SystemTime;

use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction};

use super::message_read_write::{clear_push_notifications, note_read_count};

pub(super) const PATH: &str = "/api/v1/mark_all_as_read";
pub(super) const SESSION_PATH: &str = "/json/mark_all_as_read";
const BATCH_SIZE: u64 = 2_000;

pub(super) async fn clear_existing_pushes(
    transaction: &Transaction<'_>,
    user: i32,
) -> Result<Vec<i32>, Error> {
    let rows = transaction
        .query(
            "SELECT message_id FROM zulip.zerver_usermessage
         WHERE user_profile_id = $1 AND (flags & 4096) <> 0
         ORDER BY message_id LIMIT 10000",
            &[&user],
        )
        .await?;
    let ids = rows
        .iter()
        .map(|row| row.try_get(0))
        .collect::<Result<Vec<i32>, _>>()?;
    if ids.is_empty() {
        return Ok(ids);
    }
    clear_push_notifications(transaction, user, &ids).await
}

pub(super) async fn update_batch(
    transaction: &Transaction<'_>,
    user: i32,
    realm: i32,
) -> Result<bool, Error> {
    let count = transaction
        .execute(
            "WITH unread AS (
            SELECT id FROM zulip.zerver_usermessage
            WHERE user_profile_id = $1 AND (flags & 1) = 0
            ORDER BY message_id LIMIT $2 FOR UPDATE
         )
         UPDATE zulip.zerver_usermessage AS own SET flags = own.flags | 1
         FROM unread WHERE unread.id = own.id",
            &[&user, &(BATCH_SIZE as i64)],
        )
        .await?;
    note_read_count(transaction, user, realm, count as i32, SystemTime::now()).await?;
    Ok(count >= BATCH_SIZE)
}

pub(super) fn completed_event() -> Value {
    json!({
        "type": "update_message_flags", "op": "add", "operation": "add",
        "flag": "read", "messages": [], "all": true,
    })
}
