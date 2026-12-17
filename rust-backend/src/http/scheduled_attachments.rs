use std::collections::BTreeSet;

use tokio_postgres::{Error, Transaction};

use super::database::postgres_sql;
use crate::{attachment_access, scheduled_attachments as sql};

async fn claim(
    tx: &Transaction<'_>,
    job_id: i64,
    sender: i32,
    realm: i32,
    is_guest: bool,
    path: &str,
) -> Result<bool, Error> {
    let Some(mut file) = tx
        .query_opt(&postgres_sql(sql::LOOK_UP_ATTACHMENT_SQL), &[&path])
        .await?
    else {
        return Ok(false);
    };
    let id: i64 = file.try_get("id")?;
    if file
        .try_get::<_, Option<bool>>("is_realm_public")?
        .is_none()
    {
        tx.execute(
            &postgres_sql(attachment_access::REFRESH_REALM_PUBLIC_SQL),
            &[&realm, &id],
        )
        .await?;
        let Some(refreshed) = tx
            .query_opt(&postgres_sql(sql::RELOAD_ATTACHMENT_SQL), &[&id])
            .await?
        else {
            return Ok(false);
        };
        file = refreshed;
    }
    let public = !is_guest
        && file.try_get::<_, Option<bool>>("is_realm_public")? == Some(true)
        && file.try_get::<_, i32>("realm_id")? == realm;
    if file.try_get::<_, i32>("owner_id")? != sender && !public {
        let allowed: bool = tx
            .query_one(
                &postgres_sql(attachment_access::MESSAGE_ACCESS_SQL),
                &[&id, &sender, &is_guest, &2i16],
            )
            .await?
            .try_get(0)?;
        if !allowed {
            return Ok(false);
        }
    }
    tx.query_one(&postgres_sql(sql::LINK_EXISTING_SQL), &[&id, &job_id])
        .await?
        .try_get(0)
}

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
        let is_guest: bool = tx
            .query_one(
                "SELECT role = 600 FROM zulip.zerver_userprofile WHERE id = $1 AND realm_id = $2",
                &[&sender, &realm],
            )
            .await?
            .try_get(0)?;
        for path in added {
            if !claim(tx, job_id, sender, realm, is_guest, path).await? {
                eprintln!(
                    "User {sender} tried to share upload {path} in message {job_id}, but lacks permission"
                );
            }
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
