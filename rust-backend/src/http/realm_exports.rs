use axum::{
    http::{StatusCode, Uri},
    response::{IntoResponse, Response},
};
use serde::Serialize;
use tokio_postgres::{Error, GenericClient};

pub(super) const PATH: &str = "/api/v1/export/realm";
pub(super) const SESSION_PATH: &str = "/json/export/realm";

const SQL: &str = "
    WITH administrator AS (
        SELECT realm_id FROM zulip.zerver_userprofile
        WHERE id = $1 AND realm_id = $2 AND is_active AND role IN (100, 200)
    )
    SELECT e.id, e.acting_user_id, e.status, e.type,
           CASE WHEN e.status = 3 THEN e.export_path END AS export_path,
           TRUNC(EXTRACT(EPOCH FROM e.date_requested)::double precision)::bigint AS requested,
           TRUNC(EXTRACT(EPOCH FROM e.date_deleted)::double precision)::bigint AS deleted,
           TRUNC(EXTRACT(EPOCH FROM e.date_failed)::double precision)::bigint AS failed
    FROM administrator
    LEFT JOIN zulip.zerver_realmexport AS e
        ON e.realm_id = administrator.realm_id AND e.acting_user_id IS NOT NULL
    ORDER BY e.id
";

#[derive(Serialize)]
pub(super) struct Export {
    id: i64,
    export_time: i64,
    acting_user_id: i32,
    export_url: Option<String>,
    deleted_timestamp: Option<i64>,
    failed_timestamp: Option<i64>,
    pending: bool,
    export_from_prior_server: bool,
    export_type: &'static str,
}

pub(super) enum Outcome {
    NotAdministrator,
    Delegate,
    Exports(Vec<Export>),
}

pub(super) fn valid_origin(origin: &str) -> bool {
    let Ok(uri) = origin.parse::<Uri>() else {
        return false;
    };
    matches!(uri.scheme_str(), Some("https" | "http"))
        && uri.authority().is_some_and(|authority| {
            origin.ends_with(authority.as_str()) && !authority.as_str().contains('@')
        })
        && !origin.ends_with('/')
        && uri.path() == "/"
        && uri.query().is_none()
}

pub(super) async fn read(
    database: &impl GenericClient,
    user_id: i32,
    realm_id: i32,
    origin: &str,
) -> Result<Outcome, Error> {
    let rows = database.query(SQL, &[&user_id, &realm_id]).await?;
    if rows.is_empty() {
        return Ok(Outcome::NotAdministrator);
    }
    let mut exports = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(id) = row.try_get("id")? else {
            continue;
        };
        let status: i16 = row.try_get("status")?;
        let export_url = match (status, row.try_get::<_, Option<&str>>("export_path")?) {
            (3, Some(path)) if path.starts_with('/') => Some(format!("{origin}{path}")),
            (3, _) => return Ok(Outcome::Delegate),
            _ => None,
        };
        let export_type = match row.try_get::<_, i16>("type")? {
            1 => "public",
            2 => "full_with_consent",
            3 => "full_without_consent",
            _ => return Ok(Outcome::Delegate),
        };
        exports.push(Export {
            id,
            export_time: row.try_get("requested")?,
            acting_user_id: row.try_get("acting_user_id")?,
            export_url,
            deleted_timestamp: row.try_get("deleted")?,
            failed_timestamp: row.try_get("failed")?,
            pending: matches!(status, 1 | 2),
            export_from_prior_server: status == 6,
            export_type,
        });
    }
    Ok(Outcome::Exports(exports))
}

pub(super) async fn admin_recipients(
    tx: &impl GenericClient,
    realm: i32,
) -> Result<Vec<i32>, Error> {
    tx.query(
        "SELECT id FROM zulip.zerver_userprofile WHERE realm_id=$1 AND is_active
           AND NOT is_bot AND role IN (100,200) ORDER BY id",
        &[&realm],
    )
    .await?
    .iter()
    .map(|row| row.try_get(0))
    .collect()
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_realm_exports_web"
    } else {
        "@zulip_django_realm_exports_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}
