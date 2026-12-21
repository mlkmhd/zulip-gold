use serde_json::Value;
use tokio_postgres::{Error, Transaction};

pub(super) struct RealmWrite<'a> {
    pub transaction: Transaction<'a>,
    pub realm: i32,
    pub actor: i32,
    role: Option<i16>,
    pub restricts_email_domains: bool,
    pub default_code_language: String,
}

pub(super) enum Ordered {
    ChannelFolders,
    ProfileFields,
}

impl<'a> RealmWrite<'a> {
    pub async fn lock(transaction: Transaction<'a>, actor: i32, realm: i32) -> Result<Self, Error> {
        // Keep the live authorization and the realm settings used to choose
        // the transaction's effects stable until the write commits.
        let row = transaction
            .query_opt(
                "SELECT u.role, r.emails_restricted_to_domains, r.default_code_block_language
             FROM zulip.zerver_userprofile AS u JOIN zulip.zerver_realm AS r ON r.id = u.realm_id
             WHERE u.id = $1 AND r.id = $2 AND u.is_active AND NOT r.deactivated
             FOR NO KEY UPDATE OF r, u",
                &[&actor, &realm],
            )
            .await?;
        let (role, restricts_email_domains, default_code_language) = match row {
            Some(row) => (Some(row.try_get(0)?), row.try_get(1)?, row.try_get(2)?),
            None => (None, false, String::new()),
        };
        Ok(Self {
            transaction,
            realm,
            actor,
            role,
            restricts_email_domains,
            default_code_language,
        })
    }

    pub fn has_actor(&self) -> bool {
        self.role.is_some()
    }

    pub fn is_owner(&self) -> bool {
        self.role == Some(100)
    }

    pub fn is_administrator(&self) -> bool {
        matches!(self.role, Some(100 | 200))
    }

    pub async fn reorder(&self, ordered: Ordered, ids: &[i64]) -> Result<bool, Error> {
        let table = match ordered {
            Ordered::ChannelFolders => "zulip.zerver_channelfolder",
            Ordered::ProfileFields => "zulip.zerver_customprofilefield",
        };
        let missing = format!(
            "SELECT 1 FROM {table}
             WHERE realm_id = $1 AND NOT (id = ANY($2::bigint[])) LIMIT 1"
        );
        if self
            .transaction
            .query_opt(&missing, &[&self.realm, &ids])
            .await?
            .is_some()
        {
            return Ok(false);
        }
        // Django's mapping uses the last occurrence of a repeated ID.
        let update = format!(
            "UPDATE {table} AS target SET \"order\" = ordering.position
             FROM (SELECT id, (max(ordinality) - 1)::integer AS position
                   FROM unnest($2::bigint[]) WITH ORDINALITY AS supplied(id, ordinality)
                   GROUP BY id) AS ordering
             WHERE target.realm_id = $1 AND target.id = ordering.id"
        );
        self.transaction
            .execute(&update, &[&self.realm, &ids])
            .await?;
        Ok(true)
    }

    pub async fn audit_and_recipients(
        &self,
        event_type: i16,
        audit: Value,
    ) -> Result<Vec<i32>, Error> {
        self.audit_and_recipients_as(event_type, audit, Some(self.actor))
            .await
    }

    pub async fn audit_and_recipients_as(
        &self,
        event_type: i16,
        audit: Value,
        acting_user: Option<i32>,
    ) -> Result<Vec<i32>, Error> {
        self.audit_as(event_type, audit, acting_user).await?;
        self.recipients().await
    }

    pub async fn audit_as(
        &self,
        event_type: i16,
        audit: Value,
        acting_user: Option<i32>,
    ) -> Result<(), Error> {
        self.audit(event_type, audit, acting_user, None).await
    }

    pub async fn audit_folder(
        &self,
        folder: i64,
        event_type: i16,
        audit: Option<Value>,
    ) -> Result<(), Error> {
        self.audit(
            event_type,
            audit.unwrap_or_else(|| serde_json::json!({})),
            Some(self.actor),
            Some(folder),
        )
        .await
    }

    async fn audit(
        &self,
        event_type: i16,
        audit: Value,
        acting_user: Option<i32>,
        folder: Option<i64>,
    ) -> Result<(), Error> {
        self.transaction
            .execute(
                "INSERT INTO zulip.zerver_realmauditlog
                (realm_id, acting_user_id, event_type, event_time, extra_data, backfilled,
                 modified_channel_folder_id)
             VALUES ($1, $2, $3, clock_timestamp(), CAST($4 AS text)::jsonb, false, $5)",
                &[
                    &self.realm,
                    &acting_user,
                    &event_type,
                    &audit.to_string(),
                    &folder,
                ],
            )
            .await?;
        Ok(())
    }

    pub async fn recipients(&self) -> Result<Vec<i32>, Error> {
        active_recipients(&self.transaction, self.realm).await
    }
}

pub(super) async fn active_recipients(
    transaction: &Transaction<'_>,
    realm: i32,
) -> Result<Vec<i32>, Error> {
    transaction
        .query(
            "SELECT id FROM zulip.zerver_userprofile WHERE realm_id = $1 AND is_active ORDER BY id",
            &[&realm],
        )
        .await?
        .iter()
        .map(|row| row.try_get(0))
        .collect()
}
