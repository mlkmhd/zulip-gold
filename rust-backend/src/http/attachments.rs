use serde::Serialize;
use serde_json::{Value, json};
use tokio_postgres::{Client, Error, Row, Transaction};

use super::attachment_delete::realm_upload_usage;

pub(super) const PATH: &str = "/api/v1/attachments";
pub(super) const SESSION_PATH: &str = "/json/attachments";

#[derive(Serialize)]
pub(super) struct Attachment {
    id: i64,
    name: String,
    path_id: String,
    size: i32,
    create_time: i64,
    message_ids: Vec<i32>,
}

impl Attachment {
    fn from_row(row: &Row, id: i64) -> Result<Self, Error> {
        Ok(Self {
            id,
            name: row.try_get("file_name")?,
            path_id: row.try_get("path_id")?,
            size: row.try_get("size")?,
            create_time: row.try_get("create_time")?,
            message_ids: row.try_get("message_ids")?,
        })
    }
}

pub(super) async fn lock_owned_files(
    tx: &Transaction<'_>,
    paths: &[&str],
    sender: i32,
    realm: i32,
    allow_images: bool,
) -> Result<Option<Vec<i64>>, Error> {
    let rows = tx
        .query(
            "SELECT id FROM zulip.zerver_attachment a
         WHERE a.path_id=ANY($1) AND a.owner_id=$2 AND a.realm_id=$3
           AND ($4 OR NOT EXISTS (
               SELECT FROM zulip.zerver_imageattachment i WHERE i.path_id=a.path_id
           ))
         ORDER BY id FOR NO KEY UPDATE",
            &[&paths, &sender, &realm, &allow_images],
        )
        .await?;
    if rows.len() != paths.len() {
        return Ok(None);
    }
    rows.iter()
        .map(|row| row.try_get(0))
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}

pub(super) async fn claim_file(
    tx: &Transaction<'_>,
    id: i64,
    message: i32,
    realm: i32,
    public: bool,
) -> Result<Value, Error> {
    tx.execute(
        "INSERT INTO zulip.zerver_attachment_messages (attachment_id, message_id) VALUES ($1, $2)",
        &[&id, &message],
    )
    .await?;
    let row = tx
        .query_one(
            "UPDATE zulip.zerver_attachment a
             SET is_realm_public = COALESCE(a.is_realm_public, false) OR $2,
                 is_web_public = COALESCE(a.is_web_public, false)
             WHERE a.id=$1
             RETURNING a.file_name, a.path_id, a.size,
                       floor(extract(epoch FROM a.create_time))::bigint AS create_time,
                       ARRAY(SELECT l.message_id FROM zulip.zerver_attachment_messages l
                             WHERE l.attachment_id=a.id ORDER BY l.message_id) AS message_ids",
            &[&id, &public],
        )
        .await?;
    Ok(json!({
        "type": "attachment",
        "op": "update",
        "attachment": Attachment::from_row(&row, id)?,
        "upload_space_used": realm_upload_usage(tx, realm).await?,
    }))
}

pub(super) async fn list(
    database: &Client,
    user_id: i32,
    realm_id: i32,
) -> Result<(Vec<Attachment>, i128), Error> {
    // Realm usage adds uploads at and after the latest daily analytics snapshot.
    let rows = database
        .query(
            "WITH latest_count AS (
                SELECT value, end_time FROM zulip.analytics_realmcount
                WHERE realm_id = $2 AND property = 'upload_quota_used_bytes::day' AND subgroup IS NULL
                ORDER BY end_time DESC LIMIT 1
             ), usage AS (
                SELECT COALESCE((SELECT value FROM latest_count), 0) AS recorded,
                       COALESCE(sum(size), 0) AS added
                FROM zulip.zerver_attachment
                WHERE realm_id = $2
                  AND create_time >= COALESCE((SELECT end_time FROM latest_count), '-infinity')
             )
             SELECT a.id, a.file_name, a.path_id, a.size, usage.recorded, usage.added,
                    floor(extract(epoch FROM a.create_time))::bigint AS create_time,
                    ARRAY(
                        SELECT link.message_id FROM zulip.zerver_attachment_messages AS link
                        WHERE link.attachment_id = a.id
                    ) AS message_ids
             FROM usage LEFT JOIN zulip.zerver_attachment AS a ON a.owner_id = $1",
            &[&user_id, &realm_id],
        )
        .await?;
    let usage = rows
        .first()
        .expect("aggregate returns one row even without attachments");
    let recorded: i64 = usage.try_get("recorded")?;
    let added: i64 = usage.try_get("added")?;
    let mut attachments = Vec::new();
    for row in rows {
        if let Some(id) = row.try_get("id")? {
            attachments.push(Attachment::from_row(&row, id)?);
        }
    }
    Ok((attachments, i128::from(recorded) + i128::from(added)))
}
