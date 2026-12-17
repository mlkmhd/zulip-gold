use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio_postgres::Error;

use super::{form::Form, realm_write::RealmWrite};
use crate::draft_text::is_python_whitespace;

pub(super) const CREATE_PATH: &str = "/api/v1/channel_folders/create";
pub(super) const SESSION_CREATE_PATH: &str = "/json/channel_folders/create";
pub(super) const DETAIL_PATH: &str = "/api/v1/channel_folders/{id}";
pub(super) const SESSION_DETAIL_PATH: &str = "/json/channel_folders/{id}";
pub(super) const DETAIL_FIELDS: &[&str] = &["name", "description", "is_archived"];
pub(super) const ORDER: &str = "order";

pub(super) enum Change {
    Add { name: String, description: String },
    Reorder(Vec<i64>),
    Update(i64, Option<Field>),
}

pub(super) enum Field {
    Name(String),
    Description(String),
    Archived(bool),
}

pub(super) enum Rejection {
    AdministratorRequired,
    Missing,
    Duplicate,
    InUse,
    InvalidOrder,
}

pub(super) struct Updated {
    pub id: Option<i64>,
    pub event: Option<Value>,
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_channel_folders_web"
    } else {
        "@zulip_django_channel_folders_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}

fn name(value: &str) -> Option<String> {
    let supported = value.chars().count() <= 60
        && !value.trim_matches(is_python_whitespace).is_empty()
        && value.chars().all(|c| {
            let code = u32::from(c);
            !c.is_control() && !(0xfdd0..=0xfdef).contains(&code) && code & 0xffff < 0xfffe
        });
    supported.then(|| value.to_owned())
}

fn description(value: &str) -> Option<String> {
    // This subset renders as a single paragraph with no inline syntax.
    let supported = value.len() <= 1024
        && value == value.trim()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b' ');
    supported.then(|| value.to_owned())
}

impl Change {
    pub fn from_post(form: &Form) -> Option<Self> {
        if form.post_value("method").is_some() {
            return None;
        }
        Some(Self::Add {
            name: name(form.value("name")?)?,
            description: description(form.value("description")?)?,
        })
    }

    pub fn reorder(form: &Form) -> Option<Self> {
        serde_json::from_str::<Vec<i64>>(form.value(ORDER)?)
            .ok()
            .map(Self::Reorder)
    }

    pub fn update(id: i64, form: &Form) -> Option<Self> {
        let field = match (
            form.value("name"),
            form.value("description"),
            form.json_bool("is_archived").ok()?,
        ) {
            (None, None, None) => None,
            (Some(value), None, None) => Some(Field::Name(name(value)?)),
            (None, Some(value), None) => Some(Field::Description(description(value)?)),
            (None, None, Some(value)) => Some(Field::Archived(value)),
            // Django writes separate fields in separate transactions.
            _ => return None,
        };
        Some(Self::Update(id, field))
    }

    pub async fn prepare<'tx>(
        &self,
        transaction: tokio_postgres::Transaction<'tx>,
        actor: i32,
        realm: i32,
    ) -> Result<Option<RealmWrite<'tx>>, Error> {
        let write = RealmWrite::lock(transaction, actor, realm).await?;
        if let Self::Update(id, Some(Field::Archived(false))) = self
            && write.is_administrator()
            && write
                .transaction
                .query_opt(
                    "SELECT 1 FROM zulip.zerver_channelfolder AS folder
                     JOIN zulip.zerver_channelfolder AS active
                       ON active.realm_id = folder.realm_id AND NOT active.is_archived
                       AND lower(active.name) = lower(folder.name)
                     WHERE folder.realm_id = $1 AND folder.id = $2 AND folder.is_archived",
                    &[&realm, id],
                )
                .await?
                .is_some()
        {
            return Ok(None);
        }
        Ok(Some(write))
    }

    pub async fn apply(&self, write: &RealmWrite<'_>) -> Result<Result<Updated, Rejection>, Error> {
        if !write.is_administrator() {
            return Ok(Err(Rejection::AdministratorRequired));
        }
        let tx = &write.transaction;
        match self {
            Self::Add { name, description } => {
                if name_in_use(write, name).await? {
                    return Ok(Err(Rejection::Duplicate));
                }
                let rendered = format!("<p>{description}</p>");
                let Some(row) = tx.query_opt(
                    "INSERT INTO zulip.zerver_channelfolder
                        (realm_id, name, description, rendered_description, creator_id,
                         date_created, \"order\", is_archived)
                     VALUES ($1, $2, $3, $4, $5, clock_timestamp(), 0, false)
                     ON CONFLICT DO NOTHING
                     RETURNING id, trunc(extract(epoch FROM date_created)::double precision)::bigint",
                    &[&write.realm, name, description, &rendered, &write.actor],
                ).await? else {
                    return Ok(Err(Rejection::Duplicate));
                };
                let id: i64 = row.try_get(0)?;
                let date_created: i64 = row.try_get(1)?;
                tx.execute(
                    "UPDATE zulip.zerver_channelfolder SET \"order\" = $1::bigint::integer WHERE id = $1",
                    &[&id],
                ).await?;
                write.audit_folder(id, 901, None).await?;
                Ok(Ok(Updated {
                    id: Some(id),
                    event: Some(json!({
                        "type": "channel_folder", "op": "add", "channel_folder": {
                            "id": id, "name": name, "description": description,
                            "rendered_description": rendered, "order": id,
                            "creator_id": write.actor, "date_created": date_created,
                            "is_archived": false,
                        }
                    })),
                }))
            }
            Self::Reorder(ids) => {
                if tx
                    .query_opt(
                        "SELECT 1 FROM zulip.zerver_channelfolder
                     WHERE realm_id = $1 AND NOT (id = ANY($2::bigint[])) LIMIT 1",
                        &[&write.realm, ids],
                    )
                    .await?
                    .is_some()
                {
                    return Ok(Err(Rejection::InvalidOrder));
                }
                tx.execute(
                    "UPDATE zulip.zerver_channelfolder AS folder SET \"order\" = ordering.position
                     FROM (SELECT id, (max(ordinality) - 1)::integer AS position
                           FROM unnest($2::bigint[]) WITH ORDINALITY AS supplied(id, ordinality)
                           GROUP BY id) AS ordering
                     WHERE folder.realm_id = $1 AND folder.id = ordering.id",
                    &[&write.realm, ids],
                )
                .await?;
                Ok(Ok(Updated {
                    id: None,
                    event: Some(json!({"type": "channel_folder", "op": "reorder", "order": ids})),
                }))
            }
            Self::Update(id, field) => update(write, *id, field.as_ref()).await,
        }
    }
}

async fn name_in_use(write: &RealmWrite<'_>, name: &str) -> Result<bool, Error> {
    Ok(write
        .transaction
        .query_opt(
            "SELECT 1 FROM zulip.zerver_channelfolder
         WHERE realm_id = $1 AND NOT is_archived AND upper(name::text) = upper($2) LIMIT 1",
            &[&write.realm, &name],
        )
        .await?
        .is_some())
}

async fn update(
    write: &RealmWrite<'_>,
    id: i64,
    field: Option<&Field>,
) -> Result<Result<Updated, Rejection>, Error> {
    let tx = &write.transaction;
    let Some(row) = tx
        .query_opt(
            "SELECT name, description, is_archived FROM zulip.zerver_channelfolder
         WHERE realm_id = $1 AND id = $2 FOR NO KEY UPDATE",
            &[&write.realm, &id],
        )
        .await?
    else {
        return Ok(Err(Rejection::Missing));
    };
    let (event_type, audit, data) = match field {
        Some(Field::Name(value)) if row.try_get::<_, &str>("name")? != value => {
            if name_in_use(write, value).await? {
                return Ok(Err(Rejection::Duplicate));
            }
            tx.execute(
                "UPDATE zulip.zerver_channelfolder SET name = $2 WHERE id = $1",
                &[&id, value],
            )
            .await?;
            let audit = json!({"1": row.try_get::<_, &str>("name")?, "2": value});
            (902, Some(audit), json!({"name": value}))
        }
        Some(Field::Description(value)) if row.try_get::<_, &str>("description")? != value => {
            let rendered = format!("<p>{value}</p>");
            tx.execute(
                "UPDATE zulip.zerver_channelfolder SET description = $2, rendered_description = $3
                 WHERE id = $1",
                &[&id, value, &rendered],
            )
            .await?;
            let audit = json!({
                "1": row.try_get::<_, &str>("description")?, "2": value,
            });
            (
                903,
                Some(audit),
                json!({"description": value, "rendered_description": rendered}),
            )
        }
        Some(Field::Archived(value)) if row.try_get::<_, bool>("is_archived")? != *value => {
            if *value
                && tx
                    .query_opt(
                        "SELECT 1 FROM zulip.zerver_stream WHERE folder_id = $1 LIMIT 1",
                        &[&id],
                    )
                    .await?
                    .is_some()
            {
                return Ok(Err(Rejection::InUse));
            }
            tx.execute(
                "UPDATE zulip.zerver_channelfolder SET is_archived = $2 WHERE id = $1",
                &[&id, value],
            )
            .await?;
            (
                if *value { 904 } else { 905 },
                None,
                json!({"is_archived": value}),
            )
        }
        _ => {
            return Ok(Ok(Updated {
                id: None,
                event: None,
            }));
        }
    };
    write.audit_folder(id, event_type, audit).await?;
    Ok(Ok(Updated {
        id: None,
        event: Some(json!({
            "type": "channel_folder", "op": "update", "channel_folder_id": id, "data": data,
        })),
    }))
}
