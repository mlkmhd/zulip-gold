use std::sync::Arc;

use axum::{
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::json;

use crate::http::{locale::Locales, realm_assets, user_agent};

use super::{Login, NEVER_CACHE, native_host};

pub(super) const PATH: &str = "/api/v1/server_settings";
const SOURCE_VERSION: &str = include_str!("../../../../version.py");
const DEFAULT_ICON: &str = "/static/images/default-avatar.png";

pub(super) struct Version {
    release: &'static str,
    feature_level: u32,
}

impl Version {
    pub(super) fn from_source() -> Option<Self> {
        let setting = |name| {
            SOURCE_VERSION.lines().find_map(|line| {
                let (key, value) = line.split_once(" = ")?;
                (key == name).then_some(value)
            })
        };
        let release = setting("ZULIP_VERSION")?
            .strip_prefix('"')?
            .strip_suffix('"')?;
        let feature_level = setting("API_FEATURE_LEVEL")?.parse().ok()?;
        Some(Self {
            release,
            feature_level,
        })
    }
}

pub(super) async fn serve(State(state): State<Arc<Login>>, headers: HeaderMap) -> Response {
    let language = Locales::for_request(&headers);
    let response_headers = [
        (header::CONTENT_TYPE, "application/json"),
        (header::CONTENT_LANGUAGE, language),
        (header::VARY, "Accept-Language, User-Agent"),
        (header::CACHE_CONTROL, NEVER_CACHE),
    ];
    if !native_host(&state, &headers) {
        return (
            StatusCode::BAD_REQUEST,
            response_headers,
            json!({"result":"error", "code":"BAD_REQUEST", "msg":"Invalid subdomain"}).to_string(),
        )
            .into_response();
    }
    let Some(version) = &state.native_version else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Ok(db) = state.database.client().await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let row = db
        .query_opt(
            "SELECT r.name, r.icon_source::text, r.icon_version::integer, r.rendered_description,
                EXISTS (SELECT 1 FROM zulip.zerver_realmauthenticationmethod m
                        WHERE m.realm_id=r.id AND m.name='Email') AS email,
                EXISTS (SELECT 1 FROM zulip.zerver_realmauthenticationmethod m
                        WHERE m.realm_id=r.id AND m.name='LDAP') AS ldap
         FROM zulip.zerver_realm r WHERE r.id=$1 AND NOT r.deactivated",
            &[&state.realm_id],
        )
        .await;
    let row = match row {
        Ok(Some(row)) => row,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => {
            eprintln!("Native server settings could not read organization metadata: {error}");
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
    };
    let email: bool = row.get("email");
    let ldap = state.ldap.is_some() && row.get::<_, bool>("ldap");
    let source = if state.native_uploads.is_some() {
        row.get::<_, &str>(1)
    } else {
        "G"
    };
    let icon = realm_assets::icon_url(
        state.realm_id,
        &state.realm_subdomain,
        source,
        row.get(2),
        false,
        DEFAULT_ICON,
        "/user_avatars/",
    );
    let incompatible = headers.get(header::USER_AGENT).is_some_and(|agent| {
        user_agent::parse(&user_agent::decode(agent))
            .and_then(|parts| parts.name("name"))
            .is_some_and(|name| name.as_str() == "ZulipInvalid")
    });
    let realm_url = format!("https://{}", state.host.to_str().expect("validated host"));
    (
        response_headers,
        json!({
            "result": "success",
            "msg": "",
            "authentication_methods": {"password":email || ldap, "email":email, "dev":false, "ldap":ldap},
            "external_authentication_methods": [],
            "email_auth_enabled": email,
            "require_email_format_usernames": !(ldap && state.ldap.as_ref()
                .is_some_and(super::Directory::allows_usernames)),
            "zulip_version": version.release,
            "zulip_merge_base": "",
            "zulip_feature_level": version.feature_level,
            "push_notifications_enabled": false,
            "is_incompatible": incompatible,
            "realm_url": realm_url,
            "realm_uri": realm_url,
            "realm_name": row.get::<_, &str>("name"),
            "realm_icon": icon,
            "realm_description": row.get::<_, Option<&str>>("rendered_description").unwrap_or(""),
            "realm_web_public_access_enabled": false,
        })
        .to_string(),
    )
        .into_response()
}
