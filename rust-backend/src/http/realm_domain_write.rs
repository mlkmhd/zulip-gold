use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction};

use super::{form::Form, realm_domains, realm_write::RealmWrite};
use crate::draft_text::is_python_whitespace;

pub(super) const DETAIL_PATH: &str = "/api/v1/realm/domains/{domain}";
pub(super) const SESSION_DETAIL_PATH: &str = "/json/realm/domains/{domain}";
pub(super) const ALLOW_SUBDOMAINS: &str = "allow_subdomains";

const MAX_STORED_DOMAIN_LENGTH: usize = 80;

pub(super) enum Change {
    Add(String, bool),
    Update(String, bool),
    Remove(String),
}

pub(super) enum Outcome {
    OwnerRequired,
    Duplicate,
    Missing,
    Changed {
        id: Option<i64>,
        event: Value,
        recipients: Vec<i32>,
    },
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_realm_domains_web"
    } else {
        "@zulip_django_realm_domains_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}

impl Change {
    pub fn from_post(form: &Form) -> Option<Self> {
        if form.post_value("method").is_some() {
            return None;
        }
        let domain = form
            .value("domain")?
            .trim_matches(is_python_whitespace)
            .to_lowercase();
        if domain.len() > MAX_STORED_DOMAIN_LENGTH
            || !domain.contains('.')
            || domain.split('.').any(|label| {
                label.is_empty()
                    || label.starts_with('-')
                    || label.ends_with('-')
                    || !label.bytes().all(|byte| {
                        byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-'
                    })
            })
        {
            return None;
        }
        Some(Self::Add(domain, form.json_bool(ALLOW_SUBDOMAINS).ok()??))
    }

    pub fn domain(&self) -> &str {
        match self {
            Self::Add(domain, _) | Self::Update(domain, _) | Self::Remove(domain) => domain,
        }
    }

    pub async fn prepare<'tx>(
        &self,
        transaction: Transaction<'tx>,
        actor: i32,
        realm: i32,
    ) -> Result<Option<RealmWrite<'tx>>, Error> {
        let write = RealmWrite::lock(transaction, actor, realm).await?;
        // Django updates additional data when a restricted realm loses
        // its last domain.
        let delegate =
            write.is_owner() && matches!(self, Self::Remove(_)) && write.restricts_email_domains;
        Ok((!delegate).then_some(write))
    }

    pub async fn apply(&self, write: &RealmWrite<'_>) -> Result<Outcome, Error> {
        if !write.is_owner() {
            return Ok(Outcome::OwnerRequired);
        }
        let tx = &write.transaction;
        let domain = self.domain();
        let (id, allowed, op, event_type, audit_key) =
            match self {
                Change::Add(_, allowed) => {
                    let Some(row) = tx.query_opt(
                    "INSERT INTO zulip.zerver_realmdomain (realm_id, domain, allow_subdomains)
                     VALUES ($1, $2, $3) ON CONFLICT (realm_id, domain) DO NOTHING RETURNING id",
                    &[&write.realm, &domain, allowed],
                ).await? else {
                    return Ok(Outcome::Duplicate);
                };
                    (
                        Some(row.try_get(0)?),
                        *allowed,
                        "add",
                        218i16,
                        "added_domain",
                    )
                }
                Change::Update(_, allowed) => {
                    if tx
                        .execute(
                            "UPDATE zulip.zerver_realmdomain SET allow_subdomains = $3
                     WHERE realm_id = $1 AND domain = $2",
                            &[&write.realm, &domain, allowed],
                        )
                        .await?
                        == 0
                    {
                        return Ok(Outcome::Missing);
                    }
                    (None, *allowed, "change", 219, "changed_domain")
                }
                Change::Remove(_) => {
                    let Some(row) = tx.query_opt(
                    "DELETE FROM zulip.zerver_realmdomain WHERE realm_id = $1 AND domain = $2
                     RETURNING allow_subdomains",
                    &[&write.realm, &domain],
                ).await? else {
                    return Ok(Outcome::Missing);
                };
                    (None, row.try_get(0)?, "remove", 220, "removed_domain")
                }
            };
        let domains = realm_domains::list(tx, write.realm).await?;
        let edited = json!({"domain": domain, "allow_subdomains": allowed});
        let audit = json!({"realm_domains": domains, audit_key: edited});
        let recipients = write.audit_and_recipients(event_type, audit).await?;
        let event = if op == "remove" {
            json!({"type": "realm_domains", "op": "remove", "domain": domain})
        } else {
            json!({"type": "realm_domains", "op": op, "realm_domain": edited})
        };
        Ok(Outcome::Changed {
            id,
            event,
            recipients,
        })
    }
}
