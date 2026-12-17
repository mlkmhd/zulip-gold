use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction};

use super::realm_write::RealmWrite;

pub(super) const EMAIL_PATH: &str = "/api/v1/invites/{id}";
pub(super) const EMAIL_SESSION_PATH: &str = "/json/invites/{id}";
pub(super) const LINK_PATH: &str = "/api/v1/invites/multiuse/{id}";
pub(super) const LINK_SESSION_PATH: &str = "/json/invites/multiuse/{id}";

pub(super) fn confirmation_key() -> String {
    // Twenty-four independent base32 characters match Django's key format.
    let alphabet = b"abcdefghijklmnopqrstuvwxyz234567";
    rand::random::<[u8; 24]>()
        .into_iter()
        .map(|byte| alphabet[usize::from(byte & 31)] as char)
        .collect()
}

pub(super) async fn clear_reminders(
    transaction: &Transaction<'_>,
    email: &str,
) -> Result<(), Error> {
    // Django clears invitation reminders by address, across organizations.
    let ids = transaction
        .query(
            "SELECT id::bigint FROM zulip.zerver_scheduledemail
         WHERE type = 3 AND upper(address::text) = upper($1::text)
         ORDER BY id FOR UPDATE",
            &[&email],
        )
        .await?
        .iter()
        .map(|row| row.try_get(0))
        .collect::<Result<Vec<i64>, _>>()?;
    if !ids.is_empty() {
        transaction
            .execute(
                "DELETE FROM zulip.zerver_scheduledemail_users WHERE scheduledemail_id = ANY($1)",
                &[&ids],
            )
            .await?;
        transaction
            .execute(
                "DELETE FROM zulip.zerver_scheduledemail WHERE id = ANY($1)",
                &[&ids],
            )
            .await?;
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Email,
    Link,
}

impl Kind {
    fn model(self) -> &'static str {
        match self {
            Self::Email => "preregistrationuser",
            Self::Link => "multiuseinvite",
        }
    }

    fn confirmation_type(self) -> i16 {
        match self {
            Self::Email => 2,
            Self::Link => 6,
        }
    }

    pub fn activity_name(self) -> &'static str {
        match self {
            Self::Email => "revoke_user_invite",
            Self::Link => "revoke_multiuse_invite",
        }
    }
}

pub(super) struct Removal<'a> {
    write: RealmWrite<'a>,
    kind: Kind,
    id: i64,
    confirmation: i64,
    referrer: i32,
    email: Option<String>,
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_invitation_write_web"
    } else {
        "@zulip_django_invitation_write_api"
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
        kind: Kind,
        id: i64,
    ) -> Result<Option<Self>, Error> {
        let write = RealmWrite::lock(transaction, actor, realm).await?;
        if !write.has_actor() {
            return Ok(None);
        }
        let (email, status) = match kind {
            Kind::Email => ("p.email", "p.status = 0"),
            Kind::Link => ("NULL::text", "p.status <> 2"),
        };
        let model = kind.model();
        let query = format!(
            "SELECT p.referred_by_id, p.invited_as, {email} AS email
             FROM zulip.zerver_{model} AS p
             JOIN zulip.zerver_userprofile AS referrer ON referrer.id = p.referred_by_id
             JOIN zulip.zerver_userprofile AS actor ON actor.id = $1
               AND actor.role <> 600 AND NOT actor.is_bot
             WHERE p.id = $3 AND p.realm_id = $2 AND referrer.realm_id = $2 AND {status}
             FOR UPDATE OF p",
        );
        let Some(row) = write
            .transaction
            .query_opt(&query, &[&actor, &realm, &id])
            .await?
        else {
            return Ok(None);
        };
        let referrer: i32 = row.try_get("referred_by_id")?;
        let invited_as: i16 = row.try_get("invited_as")?;
        if referrer != actor
            && (!write.is_administrator() || (invited_as == 100 && !write.is_owner()))
        {
            return Ok(None);
        }
        let confirmations = write
            .transaction
            .query(
                "SELECT c.id::bigint
             FROM zulip.confirmation_confirmation AS c
             JOIN zulip.django_content_type AS t
               ON t.id = c.content_type_id AND t.app_label = 'zerver' AND t.model = $1
             WHERE c.object_id = $2 AND c.type = $3",
                &[&model, &id, &kind.confirmation_type()],
            )
            .await?;
        let [confirmation] = confirmations.as_slice() else {
            return Ok(None);
        };
        Ok(Some(Self {
            write,
            kind,
            id,
            confirmation: confirmation.try_get(0)?,
            referrer,
            email: row.try_get("email")?,
        }))
    }

    pub async fn apply(&self) -> Result<(Value, Vec<i32>), Error> {
        let transaction = &self.write.transaction;
        let model = self.kind.model();
        let statement = format!("UPDATE zulip.zerver_{model} SET status = 2 WHERE id = $1");
        transaction.execute(&statement, &[&self.id]).await?;
        if let Some(email) = &self.email {
            clear_reminders(transaction, email).await?;
        }
        self.write
            .audit_as(
                1001,
                json!({
                    "confirmation_id": self.confirmation,
                    "invitation_type": self.kind.confirmation_type(),
                    "invitation_object_id": self.id,
                }),
                Some(self.write.actor),
            )
            .await?;
        let audience = audience(transaction, self.write.realm, self.referrer).await?;
        Ok((json!({"type": "invites_changed"}), audience))
    }

    pub async fn commit(self) -> Result<(), Error> {
        self.write.transaction.commit().await
    }
}

pub(super) async fn audience(
    transaction: &Transaction<'_>,
    realm: i32,
    referrer: i32,
) -> Result<Vec<i32>, Error> {
    transaction
        .query(
            "SELECT id FROM zulip.zerver_userprofile
             WHERE id = $2 OR (realm_id = $1 AND is_active AND role IN (100, 200))
             ORDER BY is_active AND role IN (100, 200) DESC, id",
            &[&realm, &referrer],
        )
        .await?
        .iter()
        .map(|row| row.try_get(0))
        .collect()
}
