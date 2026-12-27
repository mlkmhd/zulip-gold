use axum::{
    http::{StatusCode, Uri},
    response::{IntoResponse, Response},
};
use serde::Serialize;
use serde_json::{Value, json};
use tokio_postgres::{Error, GenericClient, Transaction};

use super::{form::Form, realm_write::RealmWrite};
use crate::draft_text::is_python_whitespace;

pub(super) const PATH: &str = "/api/v1/realm/playgrounds";
pub(super) const SESSION_PATH: &str = "/json/realm/playgrounds";
pub(super) const DETAIL_PATH: &str = "/api/v1/realm/playgrounds/{id}";
pub(super) const SESSION_DETAIL_PATH: &str = "/json/realm/playgrounds/{id}";
pub(super) const ADD_FIELDS: &[&str] = &["name", "pygments_language", "url_template", "client"];

pub(super) enum Change {
    Add {
        name: String,
        language: String,
        template: String,
    },
    Remove(i64),
}

pub(super) enum Outcome {
    AdministratorRequired,
    Duplicate,
    Missing,
    Changed {
        id: Option<i64>,
        event: Value,
        recipients: Vec<i32>,
    },
}

#[derive(Serialize)]
pub(super) struct Playground {
    id: i64,
    name: String,
    pygments_language: String,
    url_template: String,
}

pub(super) async fn list(
    database: &impl GenericClient,
    realm: i32,
) -> Result<Vec<Playground>, Error> {
    database
        .query(
            "SELECT id, name, pygments_language, url_template
         FROM zulip.zerver_realmplayground WHERE realm_id = $1",
            &[&realm],
        )
        .await?
        .iter()
        .map(|row| {
            Ok(Playground {
                id: row.try_get(0)?,
                name: row.try_get(1)?,
                pygments_language: row.try_get(2)?,
                url_template: row.try_get(3)?,
            })
        })
        .collect()
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_realm_playgrounds_web"
    } else {
        "@zulip_django_realm_playgrounds_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}

fn supported_template(template: &str) -> bool {
    if !template.contains("{code}") {
        return false;
    }
    let url = template.replace("{code}", "example");
    if !url
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b":/?&=._-~".contains(&byte))
    {
        return false;
    }
    url.parse::<Uri>().is_ok_and(|uri| {
        matches!(uri.scheme_str(), Some("https" | "http")) && uri.authority().is_some()
    })
}

impl Change {
    pub fn from_post(form: &Form) -> Option<Self> {
        if form.post_value("method").is_some() {
            return None;
        }
        let name = form.value("name")?.trim_matches(is_python_whitespace);
        let language = form.value("pygments_language")?;
        let template = form
            .value("url_template")?
            .trim_matches(is_python_whitespace);
        if name.is_empty()
            || name.contains('\0')
            || language.is_empty()
            || language.len() > 40
            || !language
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"_+-./#".contains(&byte))
            || matches!(language, "latex" | "math" | "quote" | "spoiler")
            || !supported_template(template)
        {
            return None;
        }
        Some(Self::Add {
            name: name.to_owned(),
            language: language.to_owned(),
            template: template.to_owned(),
        })
    }

    pub async fn prepare<'tx>(
        &self,
        transaction: Transaction<'tx>,
        actor: i32,
        realm: i32,
    ) -> Result<Option<RealmWrite<'tx>>, Error> {
        let write = RealmWrite::lock(transaction, actor, realm).await?;
        if write.is_administrator() {
            let delegate = match self {
                Self::Remove(id) => write
                    .transaction
                    .query_opt(
                        "SELECT 1 FROM zulip.zerver_realmplayground
                         WHERE realm_id = $1 AND id = $2 AND pygments_language = $3",
                        &[&realm, id, &write.default_code_language],
                    )
                    .await?
                    .is_some(),
                Self::Add { name, language, .. } => write
                    .transaction
                    .query_opt(
                        "SELECT 1 FROM zulip.zerver_realmplayground
                         WHERE realm_id = $1 AND name = $2 AND pygments_language = $3",
                        &[&realm, name, language],
                    )
                    .await?
                    .is_some(),
            };
            if delegate {
                return Ok(None);
            }
        }
        Ok(Some(write))
    }

    pub async fn apply(&self, write: &RealmWrite<'_>) -> Result<Outcome, Error> {
        if !write.is_administrator() {
            return Ok(Outcome::AdministratorRequired);
        }
        let tx = &write.transaction;
        let (id, changed, event_type, audit_key) = match self {
            Change::Add {
                name,
                language,
                template,
            } => {
                let Some(row) = tx.query_opt(
                    "INSERT INTO zulip.zerver_realmplayground (realm_id, name, pygments_language, url_template)
                     VALUES ($1, $2, $3, $4) ON CONFLICT (realm_id, pygments_language, name) DO NOTHING RETURNING id",
                    &[&write.realm, name, language, template],
                ).await? else {
                    return Ok(Outcome::Duplicate);
                };
                let id: i64 = row.try_get(0)?;
                let added = json!({
                    "id": id, "name": name, "pygments_language": language, "url_template": template,
                });
                (Some(id), added, 221i16, "added_playground")
            }
            Change::Remove(id) => {
                let Some(row) = tx
                    .query_opt(
                        "DELETE FROM zulip.zerver_realmplayground WHERE realm_id = $1 AND id = $2
                     RETURNING name, pygments_language, url_template",
                        &[&write.realm, id],
                    )
                    .await?
                else {
                    return Ok(Outcome::Missing);
                };
                let removed = json!({
                    "name": row.try_get::<_, &str>(0)?,
                    "pygments_language": row.try_get::<_, &str>(1)?,
                    "url_template": row.try_get::<_, &str>(2)?,
                });
                (None, removed, 222, "removed_playground")
            }
        };
        let playgrounds = list(tx, write.realm).await?;
        let audit = json!({"realm_playgrounds": playgrounds, audit_key: changed});
        let recipients = write.audit_and_recipients(event_type, audit).await?;
        let event = json!({"type": "realm_playgrounds", "realm_playgrounds": playgrounds});
        Ok(Outcome::Changed {
            id,
            event,
            recipients,
        })
    }
}
