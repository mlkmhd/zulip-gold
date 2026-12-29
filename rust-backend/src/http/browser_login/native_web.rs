use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::Path,
};

use aho_corasick::AhoCorasick;
use axum::{
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use rand::distr::{Alphanumeric, SampleString};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_postgres::Client;

use super::NEVER_CACHE;

const MARKERS: &[&str] = &[
    r#"{"native": "ZULIP_NATIVE_PAGE_PARAMS"}"#,
    "ZULIP_NATIVE_LOCALE",
    "ZULIP_NATIVE_REALM_NAME",
    "ZULIP_NATIVE_CSP_NONCE",
    "ZULIP_NATIVE_CSRF_TOKEN",
    r#"class="color-scheme-automatic""#,
];

#[derive(Deserialize)]
struct Language {
    code: String,
    locale: String,
}

#[derive(Deserialize)]
struct LanguageMap {
    name_map: Vec<Value>,
}

fn language_list(package: &Path) -> io::Result<Vec<Value>> {
    match fs::read(package.join("locale/language_name_map.json")) {
        Ok(catalog) => Ok(serde_json::from_slice::<LanguageMap>(&catalog)?.name_map),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(vec![
            json!({"code": "en", "locale": "en", "name": "English"}),
        ]),
        Err(error) => Err(error),
    }
}

pub(in crate::http) fn available_languages(package: &Path) -> io::Result<HashSet<String>> {
    Ok(language_list(package)?
        .iter()
        .filter_map(|entry| {
            let code = entry["code"].as_str()?;
            (code == "en" || entry["percent_translated"].as_u64().unwrap_or_default() >= 5)
                .then(|| code.to_owned())
        })
        .collect())
}

pub(super) struct Home {
    modern: String,
    classic: String,
    markers: AhoCorasick,
    languages: Vec<Value>,
    translations: HashMap<String, Value>,
    embedded_bots: bool,
    verify_two_factor: bool,
}

impl Home {
    pub(super) fn load(
        package: &Path,
        embedded_bots: bool,
        verify_two_factor: bool,
    ) -> io::Result<Self> {
        let modern = fs::read_to_string(package.join("templates/app.html"))?;
        let classic = fs::read_to_string(package.join("templates/app-classic.html"))?;
        if [modern.as_str(), classic.as_str()]
            .iter()
            .any(|template| MARKERS.iter().any(|marker| !template.contains(marker)))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid native web templates",
            ));
        }
        let locale = package.join("locale");
        let languages = language_list(package)?;
        let mut translations = HashMap::with_capacity(languages.len());
        for entry in &languages {
            let lang: Language = serde_json::from_value(entry.clone())?;
            if lang.locale.is_empty()
                || !lang
                    .locale
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'_')
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Invalid web locale",
                ));
            }
            let data = match fs::read(locale.join(&lang.locale).join("translations.json")) {
                Ok(data) => serde_json::from_slice(&data)?,
                Err(error) if error.kind() == io::ErrorKind::NotFound => json!({}),
                Err(error) => return Err(error),
            };
            translations.insert(lang.code, data);
        }
        Ok(Self {
            modern,
            classic,
            markers: AhoCorasick::new(MARKERS).expect("fixed web template markers"),
            languages,
            translations,
            embedded_bots,
            verify_two_factor,
        })
    }

    pub(super) async fn page(
        &self,
        database: &Client,
        user: i32,
        realm: i32,
        csrf_token: &str,
        cookie: Option<HeaderValue>,
    ) -> Result<Response, tokio_postgres::Error> {
        let row = database
            .query_one(
                "SELECT u.default_language, u.web_ui_version, u.web_calendar, u.web_font,
                    u.color_scheme, u.web_left_sidebar_show_avatars, r.name, r.rendered_description,
                    (SELECT extract(epoch FROM max(activity.last_visit))::double precision
                     FROM zulip.zerver_useractivity activity WHERE activity.user_profile_id = u.id
                       AND activity.query IN ('update_message_flags', 'update_message_flags_for_narrow'))
                       AS furthest_read_time
             FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r ON r.id = u.realm_id
             WHERE u.id = $1 AND r.id = $2 AND u.is_active AND NOT r.deactivated",
                &[&user, &realm],
            )
            .await?;
        let user_language: &str = row.try_get("default_language")?;
        let (language, translations) = self.translations.get_key_value(user_language).map_or_else(
            || ("en", json!({})),
            |(name, data)| (name.as_str(), data.clone()),
        );
        let version: &str = row.try_get("web_ui_version")?;
        let template = if version == "classic" {
            &self.classic
        } else {
            &self.modern
        };
        let color = match row.try_get::<_, i16>("color_scheme")? {
            2 => r#"class="dark-theme""#,
            3 => "",
            _ => r#"class="color-scheme-automatic""#,
        };
        let enrolled = self.verify_two_factor
            && super::authenticator_enrollment::enrolled(database, user).await?;
        let params = json!({
            "page_type": "home",
            "development_environment": false,
            "request_language": language,
            "apps_page_url": "https://zulip.com/apps/",
            "corporate_enabled": false,
            "embedded_bots_enabled": self.embedded_bots,
            "furthest_read_time": row.try_get::<_, Option<f64>>("furthest_read_time")?,
            "insecure_desktop_app": false,
            "is_spectator": false,
            "language_list": self.languages,
            "login_page": "/login/",
            "no_event_queue": true,
            "presence_history_limit_days_for_web_app": 365,
            "promote_sponsoring_zulip": false,
            "realm_rendered_description": row.try_get::<_, Option<&str>>("rendered_description")?.unwrap_or(""),
            "show_try_zulip_modal": false,
            "state_data": null,
            "test_suite": false,
            "translation_data": translations,
            "two_fa_enabled": self.verify_two_factor,
            "two_fa_enabled_user": enrolled,
            "warn_no_email": false,
            "web_calendar": row.try_get::<_, &str>("web_calendar")?,
            "web_font": row.try_get::<_, &str>("web_font")?,
            "web_left_sidebar_show_avatars": row.try_get::<_, bool>("web_left_sidebar_show_avatars")?,
            "web_ui_version": version,
            "non_workplace_pricing_eligible": false,
            "is_cloud_realm_with_discounted_plan": false,
        });
        let mut random = rand::rng();
        let nonce = Alphanumeric.sample_string(&mut random, 32);
        let body = self.markers.replace_all(
            template,
            &[
                &params
                    .to_string()
                    .replace('&', "\\u0026")
                    .replace('<', "\\u003c")
                    .replace('>', "\\u003e")
                    .replace('\'', "\\u0027"),
                &escape(language),
                &escape(row.try_get("name")?),
                &nonce,
                csrf_token,
                color,
            ],
        );
        let csp = format!(
            "default-src 'none'; script-src 'self' 'nonce-{nonce}'; style-src 'self' 'unsafe-inline'; \
             connect-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'; \
             font-src 'self' data:; img-src 'self' data: blob: https:; media-src 'self' blob: https:; \
             worker-src 'self' blob:"
        );
        let mut response = (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                (header::CACHE_CONTROL, NEVER_CACHE),
                (header::CONTENT_SECURITY_POLICY, &csp),
                (header::REFERRER_POLICY, "same-origin"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            ],
            body,
        )
            .into_response();
        if let Some(cookie) = cookie {
            response.headers_mut().append(header::SET_COOKIE, cookie);
        }
        Ok(response)
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\'', "&#39;")
        .replace('"', "&quot;")
}
