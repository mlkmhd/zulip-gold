use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction};

use super::{realm_emoji, realm_write::RealmWrite};

pub(super) const DETAIL_PATH: &str = "/api/v1/realm/emoji/{name}";
pub(super) const SESSION_DETAIL_PATH: &str = "/json/realm/emoji/{name}";
const REMOVED: i16 = 227;

pub(super) struct Removal<'a> {
    write: RealmWrite<'a>,
    emoji: i64,
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_realm_emoji_web"
    } else {
        "@zulip_django_realm_emoji_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}

impl<'a> Removal<'a> {
    pub async fn prepare(
        transaction: Transaction<'a>,
        actor: i32,
        realm: i32,
        name: &str,
    ) -> Result<Option<Self>, Error> {
        let write = RealmWrite::lock(transaction, actor, realm).await?;
        let Some(row) = write
            .transaction
            .query_opt(
                "SELECT id, author_id
             FROM zulip.zerver_realmemoji
             WHERE realm_id = $1 AND name = $2 AND NOT deactivated AND file_name IS NOT NULL
             FOR NO KEY UPDATE",
                &[&realm, &name],
            )
            .await?
        else {
            return Ok(None);
        };
        if !write.has_actor()
            || (!write.is_administrator() && row.try_get::<_, i32>("author_id")? != actor)
        {
            return Ok(None);
        }
        Ok(Some(Self {
            write,
            emoji: row.try_get("id")?,
        }))
    }

    pub async fn apply(&self, url_base: &str) -> Result<(Value, Vec<i32>), Error> {
        let transaction = &self.write.transaction;
        transaction
            .execute(
                "UPDATE zulip.zerver_realmemoji SET deactivated = true WHERE id = $1",
                &[&self.emoji],
            )
            .await?;
        let all_emoji = realm_emoji::list(transaction, self.write.realm, url_base).await?;
        let emoji_id = self.emoji.to_string();
        let deactivated = &all_emoji[&emoji_id];
        let users = self
            .write
            .audit_and_recipients(REMOVED, json!({"deactivated_emoji": deactivated}))
            .await?;
        let event = json!({
            "type": "realm_emoji",
            "op": "update_one",
            "emoji_id": emoji_id,
            "data": {"deactivated": true},
            "realm_emoji": all_emoji,
        });
        Ok((event, users))
    }

    pub async fn commit(self) -> Result<(), Error> {
        self.write.transaction.commit().await
    }
}
