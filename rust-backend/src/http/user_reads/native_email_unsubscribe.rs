use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Response},
};

use super::{NEVER_CACHE, UserReads, native_welcome_email, subdomain};
use crate::http::user_settings_write::Change;

const INVALID: &str = "This email unsubscribe link is invalid or has expired.";
type Error = Box<dyn std::error::Error + Send + Sync>;

enum Preference {
    Missed,
    Digest,
    Login,
    Marketing,
}

impl Preference {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "missed_messages" => Some(Self::Missed),
            "digest" => Some(Self::Digest),
            "login" => Some(Self::Login),
            "marketing" => Some(Self::Marketing),
            _ => None,
        }
    }

    fn details(&self) -> (&'static str, &'static str) {
        match self {
            Self::Missed => ("enable_offline_email_notifications", "missed message"),
            Self::Digest => ("enable_digest_emails", "digest"),
            Self::Login => ("enable_login_emails", "login"),
            Self::Marketing => ("enable_marketing_emails", "marketing"),
        }
    }
}

pub(in crate::http) async fn unsubscribe(
    State(state): State<UserReads>,
    Path((category, key)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let Some(preference) = Preference::parse(&category) else {
        return page(StatusCode::NOT_FOUND, INVALID);
    };
    let Some(realm_slug) = subdomain(&headers, &state.external_host) else {
        return page(StatusCode::NOT_FOUND, INVALID);
    };
    let valid_key = match key.len() {
        24 => key.bytes().all(|b| matches!(b, b'a'..=b'z' | b'2'..=b'7')),
        40 => key
            .bytes()
            .all(|b| b.is_ascii_digit() || b.is_ascii_lowercase()),
        _ => false,
    };
    if !valid_key {
        return page(StatusCode::NOT_FOUND, INVALID);
    }
    let (_, label) = preference.details();
    match apply(&state, &key, &realm_slug, preference).await {
        Ok(true) => page(
            StatusCode::OK,
            &format!("You have unsubscribed from Zulip {label} emails."),
        ),
        Ok(false) => page(StatusCode::NOT_FOUND, INVALID),
        Err(error) => {
            eprintln!("Could not update the email subscription: {error}");
            page(
                StatusCode::SERVICE_UNAVAILABLE,
                "Could not update the email subscription.",
            )
        }
    }
}

async fn apply(
    state: &UserReads,
    key: &str,
    realm_slug: &str,
    preference: Preference,
) -> Result<bool, Error> {
    let mut writer = state.database.writer().await?;
    let tx = writer.transaction().await?;
    let Some(account) = tx
        .query_opt(
            "SELECT u.id, r.id FROM zulip.confirmation_confirmation c
         JOIN zulip.django_content_type t ON t.id=c.content_type_id
         JOIN zulip.zerver_userprofile u ON u.id=c.object_id AND u.realm_id=c.realm_id
         JOIN zulip.zerver_realm r ON r.id=c.realm_id
         WHERE c.type=4 AND c.confirmation_key=$1 AND r.string_id=$2 AND NOT r.deactivated
           AND t.app_label='zerver' AND t.model='userprofile' AND u.is_active AND NOT u.is_bot
           AND (c.expiry_date IS NULL OR c.expiry_date >= statement_timestamp())
         FOR NO KEY UPDATE OF u",
            &[&key, &realm_slug],
        )
        .await?
    else {
        return Ok(false);
    };
    let (user, realm) = (account.try_get(0)?, account.try_get(1)?);
    let (field, _) = preference.details();
    if matches!(preference, Preference::Digest) {
        native_welcome_email::clear_scheduled(&tx, user, realm, 2).await?;
    }
    state
        .save_user_settings_in_transaction(&Change::email_opt_out(field), tx, user, realm, &[field])
        .await
        .map_err(|_| "Could not save the email preference")?;
    Ok(true)
}

fn page(status: StatusCode, text: &str) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, NEVER_CACHE), (header::REFERRER_POLICY, "no-referrer")],
        Html(format!("<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><title>Zulip</title><p>{text}</p></html>")),
    ).into_response()
}
