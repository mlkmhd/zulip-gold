use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use tokio_postgres::{Error, Transaction, error::SqlState};

use super::{
    form::Form,
    realm_write::{Ordered, RealmWrite},
};
use crate::draft_text::is_python_whitespace;

pub(super) const DETAIL_PATH: &str = "/api/v1/realm/profile_fields/{id}";
pub(super) const SESSION_DETAIL_PATH: &str = "/json/realm/profile_fields/{id}";
pub(super) const EDIT_FIELDS: &[&str] = &[
    "name",
    "hint",
    "field_data",
    "display_in_profile_summary",
    "editable_by_user",
    "required",
    "use_for_user_matching",
];
pub(super) const ORDER: &str = "order";

const SUMMARY: &str = "display_in_profile_summary";
const EDITABLE: &str = "editable_by_user";
const MATCHING: &str = "use_for_user_matching";
const SHORT_TEXT: i16 = 1;
const USER: i16 = 6;

pub(super) struct Fields {
    name: Option<String>,
    hint: Option<String>,
    summary: Option<bool>,
    editable: Option<bool>,
    required: Option<bool>,
    matching: Option<bool>,
}

pub(super) enum Change {
    Add(i16, Fields),
    Update(i64, Fields),
    Remove(i64),
    Reorder(Vec<i64>),
}

pub(super) enum Rejection {
    AdministratorRequired,
    Missing(i64),
    Duplicate,
    InvalidOrder,
    SummaryLimit,
    UnsupportedSummary,
    UnsupportedMatching,
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_profile_fields_web"
    } else {
        "@zulip_django_profile_fields_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}

fn basic_type(kind: i16) -> bool {
    matches!(kind, SHORT_TEXT | 2 | 4 | 5 | USER | 8)
}

impl Fields {
    pub fn from_form(form: &Form) -> Option<Self> {
        if form.value("field_data").is_some_and(|raw| {
            !matches!(
                serde_json::from_str::<serde_json::Value>(raw),
                Ok(serde_json::Value::Object(object)) if object.is_empty()
            )
        }) {
            return None;
        }
        let name = form.value("name").map(str::trim);
        let hint = form.value("hint");
        if name.is_some_and(|value| {
            value.trim_matches(is_python_whitespace).is_empty()
                || value.chars().count() > 40
                || value.contains('\0')
        }) || hint.is_some_and(|value| value.chars().count() > 80 || value.contains('\0'))
        {
            return None;
        }
        Some(Self {
            name: name.map(str::to_owned),
            hint: hint.map(str::to_owned),
            summary: form.json_bool(SUMMARY).ok()?,
            editable: form.json_bool(EDITABLE).ok()?,
            required: form.json_bool("required").ok()?,
            matching: form.json_bool(MATCHING).ok()?,
        })
    }

    fn validate_type(kind: i16, summary: bool, matching: bool) -> Result<(), Rejection> {
        if kind == USER && summary {
            return Err(Rejection::UnsupportedSummary);
        }
        if kind != SHORT_TEXT && matching {
            return Err(Rejection::UnsupportedMatching);
        }
        Ok(())
    }
}

impl Change {
    pub fn from_post(form: &Form) -> Option<Self> {
        if form.post_value("method").is_some() {
            return None;
        }
        let kind = serde_json::from_str::<i16>(form.value("field_type")?).ok()?;
        let fields = Fields::from_form(form)?;
        (basic_type(kind) && fields.name.is_some()).then_some(Self::Add(kind, fields))
    }

    pub fn reorder(form: &Form) -> Option<Self> {
        serde_json::from_str::<Vec<i64>>(form.value(ORDER)?)
            .ok()
            .map(Self::Reorder)
    }

    pub async fn prepare<'tx>(
        &self,
        transaction: Transaction<'tx>,
        actor: i32,
        realm: i32,
    ) -> Result<Option<RealmWrite<'tx>>, Error> {
        let write = RealmWrite::lock(transaction, actor, realm).await?;
        if let Self::Update(id, _) = self
            && write.is_administrator()
            && let Some(row) = write
                .transaction
                .query_opt(
                    "SELECT field_type, field_data FROM zulip.zerver_customprofilefield
                 WHERE realm_id = $1 AND id = $2 FOR NO KEY UPDATE",
                    &[&realm, id],
                )
                .await?
            && (!basic_type(row.try_get(0)?) || !matches!(row.try_get(1)?, "" | "{}"))
        {
            return Ok(None);
        }
        Ok(Some(write))
    }

    pub async fn apply(
        &self,
        write: &RealmWrite<'_>,
    ) -> Result<Result<Option<i64>, Rejection>, Error> {
        if !write.is_administrator() {
            return Ok(Err(Rejection::AdministratorRequired));
        }
        let tx = &write.transaction;
        match self {
            Self::Add(kind, fields) => {
                let summary = fields.summary.unwrap_or(false);
                let matching = fields.matching.unwrap_or(false);
                if summary && summary_full(write, None).await? {
                    return Ok(Err(Rejection::SummaryLimit));
                }
                if let Err(error) = Fields::validate_type(*kind, summary, matching) {
                    return Ok(Err(error));
                }
                let Some(row) = tx.query_opt(
                    "INSERT INTO zulip.zerver_customprofilefield
                        (realm_id, name, hint, field_type, field_data, \"order\",
                         required, editable_by_user, display_in_profile_summary, use_for_user_matching)
                     VALUES ($1, $2, $3, $4, '', 0, $5, $6, $7, $8)
                     ON CONFLICT (realm_id, name) DO NOTHING RETURNING id",
                    &[&write.realm, &fields.name, &fields.hint.as_deref().unwrap_or(""), kind,
                      &fields.required.unwrap_or(false), &fields.editable.unwrap_or(true), &summary, &matching],
                ).await? else {
                    return Ok(Err(Rejection::Duplicate));
                };
                let id: i64 = row.try_get(0)?;
                tx.execute(
                    "UPDATE zulip.zerver_customprofilefield SET \"order\" = $1::bigint::integer
                     WHERE id = $1",
                    &[&id],
                )
                .await?;
                Ok(Ok(Some(id)))
            }
            Self::Update(id, fields) => update(write, *id, fields).await,
            Self::Remove(id) => {
                let field = tx.query_opt(
                    "SELECT 1 FROM zulip.zerver_customprofilefield WHERE realm_id = $1 AND id = $2 FOR UPDATE",
                    &[&write.realm, id],
                ).await?;
                if field.is_none() {
                    return Ok(Err(Rejection::Missing(*id)));
                }
                tx.execute(
                    "DELETE FROM zulip.zerver_customprofilefieldvalue WHERE field_id = $1",
                    &[id],
                )
                .await?;
                tx.execute(
                    "DELETE FROM zulip.zerver_customprofilefield WHERE realm_id = $1 AND id = $2",
                    &[&write.realm, id],
                )
                .await?;
                Ok(Ok(None))
            }
            Self::Reorder(order) => {
                if !write.reorder(Ordered::ProfileFields, order).await? {
                    return Ok(Err(Rejection::InvalidOrder));
                }
                Ok(Ok(None))
            }
        }
    }
}

async fn summary_full(write: &RealmWrite<'_>, exclude: Option<i64>) -> Result<bool, Error> {
    write
        .transaction
        .query_one(
            "SELECT count(*) >= 2 FROM zulip.zerver_customprofilefield
         WHERE realm_id = $1 AND display_in_profile_summary AND id IS DISTINCT FROM $2::bigint",
            &[&write.realm, &exclude],
        )
        .await?
        .try_get(0)
}

async fn update(
    write: &RealmWrite<'_>,
    id: i64,
    fields: &Fields,
) -> Result<Result<Option<i64>, Rejection>, Error> {
    let tx = &write.transaction;
    let Some(row) = tx
        .query_opt(
            "SELECT field_type, display_in_profile_summary, use_for_user_matching
         FROM zulip.zerver_customprofilefield WHERE realm_id = $1 AND id = $2",
            &[&write.realm, &id],
        )
        .await?
    else {
        return Ok(Err(Rejection::Missing(id)));
    };
    if fields.summary == Some(true) && summary_full(write, Some(id)).await? {
        return Ok(Err(Rejection::SummaryLimit));
    }
    let summary = fields.summary.unwrap_or(row.try_get(1)?);
    let matching = fields.matching.unwrap_or(row.try_get(2)?);
    if let Err(error) = Fields::validate_type(row.try_get(0)?, summary, matching) {
        return Ok(Err(error));
    }
    let updated = tx
        .execute(
            "UPDATE zulip.zerver_customprofilefield
         SET name = COALESCE($3, name), hint = COALESCE($4, hint),
             display_in_profile_summary = COALESCE($5, display_in_profile_summary),
             editable_by_user = COALESCE($6, editable_by_user), required = COALESCE($7, required),
             use_for_user_matching = COALESCE($8, use_for_user_matching)
         WHERE realm_id = $1 AND id = $2",
            &[
                &write.realm,
                &id,
                &fields.name,
                &fields.hint,
                &fields.summary,
                &fields.editable,
                &fields.required,
                &fields.matching,
            ],
        )
        .await;
    match updated {
        Err(error) if error.code() == Some(&SqlState::UNIQUE_VIOLATION) => {
            Ok(Err(Rejection::Duplicate))
        }
        result => result.map(|_| Ok(None)),
    }
}
