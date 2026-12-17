use std::collections::BTreeSet;

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use jiter::JsonValue;
use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction, error::SqlState};

use super::{form::Form, linkifiers, realm_write::RealmWrite, scheduled_body::supports_linkifier};
use crate::draft_text::is_python_whitespace;

pub(super) const PATH: &str = "/api/v1/realm/filters";
pub(super) const SESSION_PATH: &str = "/json/realm/filters";
pub(super) const DETAIL_PATH: &str = "/api/v1/realm/filters/{id}";
pub(super) const SESSION_DETAIL_PATH: &str = "/json/realm/filters/{id}";
pub(super) const ORDER: &str = "ordered_linkifier_ids";

pub(super) struct Fields {
    pattern: String,
    template: String,
}

pub(super) enum Change {
    Add(Fields),
    Update(i64, Fields),
    Remove(i64),
    Reorder(Vec<i64>),
}

pub(super) enum Outcome {
    AdministratorRequired,
    DuplicatePattern,
    DuplicateOrderIds,
    InvalidOrderIds,
    Missing,
    Unchanged,
    Changed {
        id: Option<i64>,
        event: Value,
        recipients: Vec<i32>,
    },
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_realm_linkifiers_web"
    } else {
        "@zulip_django_realm_linkifiers_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}

impl Fields {
    pub fn from_form(form: &Form) -> Option<Self> {
        if [
            "example_input",
            "reverse_template",
            "alternative_url_templates",
        ]
        .iter()
        .any(|field| form.value(field).is_some())
        {
            return None;
        }
        let pattern = form.value("pattern")?.trim_matches(is_python_whitespace);
        let template = form
            .value("url_template")?
            .trim_matches(is_python_whitespace);
        supports_linkifier(pattern, template).then(|| Self {
            pattern: pattern.to_owned(),
            template: template.to_owned(),
        })
    }
}

impl Change {
    pub fn reorder(form: &Form) -> Option<Self> {
        let JsonValue::Array(items) = JsonValue::parse(form.value(ORDER)?.as_bytes(), true).ok()?
        else {
            return None;
        };
        let ids = items
            .iter()
            .map(|item| match item {
                JsonValue::Int(id) => Some(*id),
                _ => None,
            })
            .collect::<Option<_>>()?;
        Some(Self::Reorder(ids))
    }

    pub async fn prepare<'tx>(
        &self,
        transaction: Transaction<'tx>,
        actor: i32,
        realm: i32,
    ) -> Result<Option<RealmWrite<'tx>>, Error> {
        let write = RealmWrite::lock(transaction, actor, realm).await?;
        if !write.is_administrator() {
            return Ok(Some(write));
        }
        let (id, fields) = match self {
            Self::Add(fields) => (None, fields),
            Self::Update(id, fields) => (Some(*id), fields),
            _ => return Ok(Some(write)),
        };
        // Django owns validation errors and editor-only metadata on
        // pre-existing rows. Simple linkifiers can use the native grammar.
        let unsupported: bool = write.transaction.query_one(
            "SELECT EXISTS (
                 SELECT 1 FROM zulip.zerver_realmfilter
                 WHERE realm_id = $1 AND pattern = $2 AND id IS DISTINCT FROM $3
             ) OR EXISTS (
                 SELECT 1 FROM zulip.zerver_realmfilter WHERE realm_id = $1 AND id = $3
                   AND (example_input IS NOT NULL OR reverse_template IS NOT NULL OR alternative_url_templates <> '[]'::jsonb)
             )",
            &[&realm, &fields.pattern, &id],
        ).await?.try_get(0)?;
        Ok((!unsupported).then_some(write))
    }

    pub async fn apply(&self, write: &RealmWrite<'_>) -> Result<Outcome, Error> {
        if !write.is_administrator() {
            return Ok(Outcome::AdministratorRequired);
        }
        let tx = &write.transaction;
        let realm = write.realm;
        let (created, event_type, change) = match self {
            Self::Add(fields) => {
                let Some(row) = tx.query_opt(
                    r#"INSERT INTO zulip.zerver_realmfilter
                         (realm_id, pattern, url_template, "order", alternative_url_templates)
                       VALUES ($1, $2, $3,
                         COALESCE((SELECT max("order") FROM zulip.zerver_realmfilter) + 1, 0), '[]'::jsonb)
                       ON CONFLICT (realm_id, pattern) DO NOTHING RETURNING id"#,
                    &[&realm, &fields.pattern, &fields.template],
                ).await? else {
                    return Ok(Outcome::DuplicatePattern);
                };
                let id = row.try_get(0)?;
                (Some(id), 223i16, Some(("added_linkifier", id)))
            }
            Self::Update(id, fields) => {
                match tx
                    .execute(
                        "UPDATE zulip.zerver_realmfilter SET pattern = $3, url_template = $4
                     WHERE realm_id = $1 AND id = $2",
                        &[&realm, id, &fields.pattern, &fields.template],
                    )
                    .await
                {
                    Ok(0) => return Ok(Outcome::Missing),
                    Ok(_) => {}
                    Err(error) if error.code() == Some(&SqlState::UNIQUE_VIOLATION) => {
                        return Ok(Outcome::DuplicatePattern);
                    }
                    Err(error) => return Err(error),
                }
                (None, 224, Some(("changed_linkifier", *id)))
            }
            Self::Remove(id) => {
                let Some(row) = tx.query_opt(
                    "DELETE FROM zulip.zerver_realmfilter WHERE realm_id = $1 AND id = $2
                     RETURNING pattern, url_template, example_input, reverse_template,
                         ARRAY(SELECT jsonb_array_elements_text(alternative_url_templates)) AS alternatives",
                    &[&realm, id],
                ).await? else {
                    return Ok(Outcome::Missing);
                };
                let removed = json!({
                    "pattern": row.try_get::<_, &str>("pattern")?,
                    "url_template": row.try_get::<_, &str>("url_template")?,
                    "example_input": row.try_get::<_, Option<&str>>("example_input")?,
                    "reverse_template": row.try_get::<_, Option<&str>>("reverse_template")?,
                    "alternative_url_templates": row.try_get::<_, Vec<&str>>("alternatives")?,
                });
                let remaining = linkifiers::list(tx, realm).await?;
                let recipients = write
                    .audit_and_recipients_as(
                        225,
                        json!({"realm_linkifiers": remaining, "removed_linkifier": removed}),
                        None,
                    )
                    .await?;
                return Ok(Outcome::Changed {
                    id: None,
                    event: json!({"type": "realm_linkifiers", "realm_linkifiers": remaining}),
                    recipients,
                });
            }
            Self::Reorder(ids) => {
                let requested: BTreeSet<_> = ids.iter().copied().collect();
                if requested.len() != ids.len() {
                    return Ok(Outcome::DuplicateOrderIds);
                }
                let existing: BTreeSet<i64> = tx.query(
                    "SELECT id FROM zulip.zerver_realmfilter WHERE realm_id = $1 FOR NO KEY UPDATE",
                    &[&realm],
                ).await?.iter().map(|row| row.try_get(0)).collect::<Result<_, Error>>()?;
                if existing != requested {
                    return Ok(Outcome::InvalidOrderIds);
                }
                if ids.is_empty() {
                    return Ok(Outcome::Unchanged);
                }
                tx.execute(
                    r#"UPDATE zulip.zerver_realmfilter filters SET "order" = requested.position - 1
                       FROM unnest($2::bigint[]) WITH ORDINALITY AS requested(id, position)
                       WHERE filters.realm_id = $1 AND filters.id = requested.id"#,
                    &[&realm, ids],
                )
                .await?;
                (None, 228, None)
            }
        };
        let remaining = linkifiers::list(tx, realm).await?;
        let mut audit = json!({"realm_linkifiers": remaining});
        if let Some((key, id)) = change {
            let added = remaining
                .iter()
                .find(|row| row.id == id)
                .expect("updated linkifier in snapshot");
            audit[key] = json!(added);
        }
        let recipients = write.audit_and_recipients(event_type, audit).await?;
        Ok(Outcome::Changed {
            id: created,
            event: json!({"type": "realm_linkifiers", "realm_linkifiers": remaining}),
            recipients,
        })
    }
}
