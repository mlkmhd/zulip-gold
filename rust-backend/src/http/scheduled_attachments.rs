use std::collections::BTreeSet;

use tokio_postgres::{Error, Transaction};

use super::database::postgres_sql;
use crate::{attachment_access, scheduled_attachments as sql};

pub(super) async fn sync(
    tx: &Transaction<'_>,
    job_id: i64,
    sender: i32,
    realm: i32,
    uploads: &BTreeSet<String>,
) -> Result<(), Error> {
    let previous = tx
        .query(
            "SELECT a.path_id FROM zulip.zerver_attachment_scheduled_messages l
         JOIN zulip.zerver_attachment a ON a.id = l.attachment_id
         WHERE l.scheduledmessage_id = $1",
            &[&job_id],
        )
        .await?;
    let mut removed = Vec::new();
    let mut added: BTreeSet<_> = uploads.iter().map(String::as_str).collect();
    for row in &previous {
        let path: &str = row.try_get(0)?;
        if !added.remove(path) {
            removed.push(path);
        }
    }
    if !removed.is_empty() {
        tx.execute(&postgres_sql(sql::UNLINK_SQL), &[&removed, &job_id])
            .await?;
    }
    if !added.is_empty() {
        let paths: Vec<_> = added.iter().copied().collect();
        tx.execute(
            &postgres_sql(attachment_access::REFRESH_SCHEDULED_UPLOADS_SQL),
            &[&realm, &paths],
        )
        .await?;
        for row in tx
            .query(
                attachment_access::CLAIM_SCHEDULED_UPLOADS_SQL,
                &[&sender, &realm, &paths, &job_id],
            )
            .await?
        {
            added.remove(row.try_get::<_, &str>(0)?);
        }
        for path in added {
            eprintln!(
                "User {sender} tried to share upload {path} in message {job_id}, but lacks permission"
            );
        }
    }
    tx.execute(
        "UPDATE zulip.zerver_scheduledmessage SET has_attachment = EXISTS (
             SELECT 1 FROM zulip.zerver_attachment_scheduled_messages WHERE scheduledmessage_id = $1
         ) WHERE id = $1",
        &[&job_id],
    )
    .await?;
    Ok(())
}
