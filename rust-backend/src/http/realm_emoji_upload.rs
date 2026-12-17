use std::{io, sync::Arc};

use axum::{
    body::Bytes,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio_postgres::{Error, Transaction};

use crate::{draft_text::is_python_whitespace, send_permissions::RECURSIVE_GROUP_IDS_SQL};

use super::{
    database::postgres_sql, local_images, local_storage::LocalStorage, realm_emoji,
    realm_write::RealmWrite,
};

pub(super) struct Input {
    name: String,
    data: Bytes,
}

pub(super) struct Prepared<'a> {
    pub transaction: Transaction<'a>,
    pub path: String,
    pub data: Bytes,
    pub png: Vec<u8>,
    pub event: Value,
    pub recipients: Vec<i32>,
}

impl Input {
    pub(super) fn new(name: &str, data: Bytes) -> Option<Self> {
        let name = name.trim_matches(is_python_whitespace).replace(' ', "_");
        if !name.as_bytes().last()?.is_ascii_alphanumeric()
            || !name.bytes().all(|ch| {
                ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, b'_' | b'-')
            })
        {
            return None;
        }
        Some(Self { name, data })
    }

    pub(super) async fn prepare<'tx>(
        &self,
        transaction: Transaction<'tx>,
        actor: i32,
        realm: i32,
        storage_salt: &str,
        base: &str,
    ) -> Result<Option<Prepared<'tx>>, Error> {
        let write = RealmWrite::lock(transaction, actor, realm).await?;
        // Administrator scope preserves Django's built-in emoji override rule.
        if !write.is_administrator() {
            return Ok(None);
        }
        let tx = &write.transaction;
        let Some(row) = tx
            .query_opt(
                "SELECT r.can_add_custom_emoji_group_id FROM zulip.zerver_realm r
             JOIN zulip.zerver_userprofile u ON u.realm_id=r.id AND u.id=$1
             WHERE r.id=$2 AND NOT u.is_bot",
                &[&actor, &realm],
            )
            .await?
        else {
            return Ok(None);
        };
        let group: i64 = row.try_get(0)?;
        let groups = tx
            .query(&postgres_sql(RECURSIVE_GROUP_IDS_SQL), &[&actor])
            .await?;
        if !groups.iter().any(|row| row.get::<_, i64>(0) == group) {
            return Ok(None);
        }
        if tx.query_opt(
            "SELECT id FROM zulip.zerver_realmemoji WHERE realm_id=$1 AND name=$2 AND NOT deactivated",
            &[&realm,&self.name],
        ).await?.is_some() {
            return Ok(None);
        }
        let data = self.data.clone();
        let Ok(Some([png])) = tokio::task::spawn_blocking(move || {
            local_images::render(&data, [local_images::Shape::Square(64)])
        })
        .await
        else {
            return Ok(None);
        };
        if png.len() > 128 * 1024 {
            return Ok(None);
        }
        let Some(row) = tx.query_opt(
            "INSERT INTO zulip.zerver_realmemoji (realm_id,name,author_id,is_animated,deactivated)
             VALUES ($1,$2,$3,false,false)
             ON CONFLICT (realm_id,name) WHERE NOT deactivated DO NOTHING RETURNING id",
            &[&realm,&self.name,&actor],
        ).await? else { return Ok(None); };
        let id: i64 = row.try_get(0)?;
        let hash = Sha256::digest(format!("{storage_salt}:{id}"));
        let prefix = u32::from_be_bytes(hash[..4].try_into().expect("four digest bytes"));
        let file = format!("{prefix:08x}.png");
        tx.execute(
            "UPDATE zulip.zerver_realmemoji SET file_name=$2 WHERE id=$1",
            &[&id, &file],
        )
        .await?;
        let all_emoji = realm_emoji::list(tx, realm, base).await?;
        let new_emoji = &all_emoji[&id.to_string()];
        let recipients = write
            .audit_and_recipients(226, json!({"added_emoji":new_emoji}))
            .await?;
        let event =
            json!({"type":"realm_emoji","op":"add","emoji":new_emoji,"realm_emoji":all_emoji});
        Ok(Some(Prepared {
            transaction: write.transaction,
            path: format!("{realm}/emoji/images/{file}"),
            data: self.data.clone(),
            png,
            event,
            recipients,
        }))
    }
}

pub(super) async fn save(
    storage: Arc<LocalStorage>,
    path: String,
    data: Bytes,
    png: Vec<u8>,
) -> io::Result<()> {
    tokio::task::spawn_blocking(move || {
        let original = format!("{path}.original");
        storage.create_file(&original, &data)?;
        if let Err(error) = storage.create_file(&path, &png) {
            if let Err(error) = storage
                .plan_delete(&original)
                .and_then(|entry| entry.remove())
            {
                eprintln!("Could not remove an incomplete custom emoji: {error}");
            }
            return Err(error);
        }
        Ok(())
    })
    .await?
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let upstream = if browser {
        "@zulip_django_emoji_upload_web"
    } else {
        "@zulip_django_emoji_upload_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", upstream)],
    )
        .into_response()
}
