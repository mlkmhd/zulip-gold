use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction};

use super::{
    form::Form,
    realm_exports::{self, Outcome},
    realm_write::RealmWrite,
};

pub(super) const FIELDS: &[&str] = &["client", "export_type"];

pub(super) struct Change {
    kind: i16,
}

pub(super) struct Prepared<'a> {
    pub transaction: Transaction<'a>,
    pub id: i64,
    pub event: Value,
    pub recipients: Vec<i32>,
}

impl Change {
    pub fn from_form(form: &Form) -> Option<Self> {
        if form.value("method").is_some() {
            return None;
        }
        let kind = match form.value("export_type").unwrap_or("public") {
            "public" => 1,
            "full_with_consent" => 2,
            "full_without_consent" => 3,
            _ => return None,
        };
        Some(Self { kind })
    }

    pub async fn prepare<'tx>(
        &self,
        transaction: Transaction<'tx>,
        actor: i32,
        realm: i32,
        origin: &str,
    ) -> Result<Option<Prepared<'tx>>, Error> {
        let write = RealmWrite::lock(transaction, actor, realm).await?;
        if !write.is_administrator() || self.kind == 3 && !write.is_owner() {
            return Ok(None);
        }
        let tx = &write.transaction;
        let allowed: bool = tx
            .query_one(
                "WITH upload_count AS (
                 SELECT value,end_time FROM zulip.analytics_realmcount
                  WHERE realm_id=$1 AND property='upload_quota_used_bytes::day' AND subgroup IS NULL
                  ORDER BY end_time DESC LIMIT 1
             )
             SELECT (NOT $2 OR owner_full_content_access)
                AND (SELECT count(*) FROM zulip.zerver_realmexport WHERE realm_id=$1
                     AND date_requested >= now() - INTERVAL '7 days') < 5
                AND (SELECT COALESCE(sum(value),0) FROM zulip.analytics_realmcount
                     WHERE realm_id=$1 AND property='messages_sent:message_type:day'
                       AND (NOT $3 OR subgroup='public_stream')) <= 250000
                AND (COALESCE((SELECT value FROM upload_count),0)
                      + (SELECT COALESCE(sum(size),0) FROM zulip.zerver_attachment
                         WHERE realm_id=$1 AND create_time >= COALESCE(
                             (SELECT end_time FROM upload_count), '-infinity'))) <= 21474836480
             FROM zulip.zerver_realm WHERE id=$1",
                &[&realm, &(self.kind == 3), &(self.kind == 1)],
            )
            .await?
            .try_get(0)?;
        if !allowed {
            return Ok(None);
        }
        let id: i64 = tx.query_one(
            "INSERT INTO zulip.zerver_realmexport (realm_id,acting_user_id,type,status,date_requested)
             VALUES ($1,$2,$3,1,clock_timestamp()) RETURNING id",
            &[&realm, &actor, &self.kind],
        ).await?.try_get(0)?;
        let Outcome::Exports(exports) = realm_exports::read(tx, actor, realm, origin).await? else {
            return Ok(None);
        };
        let recipients: Vec<i32> = tx
            .query(
                "SELECT id FROM zulip.zerver_userprofile WHERE realm_id=$1 AND is_active
               AND NOT is_bot AND role IN (100,200) ORDER BY id",
                &[&realm],
            )
            .await?
            .iter()
            .map(|row| row.try_get(0))
            .collect::<Result<_, Error>>()?;
        if recipients.is_empty() {
            return Ok(None);
        }
        Ok(Some(Prepared {
            transaction: write.transaction,
            id,
            event: json!({"type":"realm_export", "exports":exports}),
            recipients,
        }))
    }
}
