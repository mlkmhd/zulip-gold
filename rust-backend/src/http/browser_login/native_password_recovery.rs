use std::{
    net::SocketAddr,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use axum::{
    Router,
    body::to_bytes,
    extract::{ConnectInfo, Path, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ctutils::CtEq;
use tokio::sync::Semaphore;
use tokio_postgres::{GenericClient, Row};

use super::{
    Form, Login, SHORT_LOGIN, WebPostScheme, csrf_for_page, native_host, native_page,
    native_redirect, password_api_key::standard_email,
};
use crate::{
    django_signing::password_reset_token,
    http::{
        activity::ActivityPublisher, rate_limit::client_address, session::cookie,
        user_create_profile::hash_password,
    },
    native_mail_job::{self, TextEmail},
};

pub(super) const START: &str = "/accounts/password/reset/";
const SENT: &str = "/accounts/password/reset/done/";
const CONFIRM: &str = "/accounts/password/reset/confirm/";
const COMPLETE: &str = "/accounts/password/done/";
const COOKIE: &str = "__Host-zulip-password-reset";
const EPOCH: u64 = 978_307_200;
const TIMEOUT: u64 = 3 * 24 * 60 * 60;
const ACCOUNT: &str = "SELECT u.id, u.email, u.delivery_email, u.password,
    coalesce(to_char(u.last_login AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS'), '') AS last_login
    FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r ON r.id=u.realm_id
    WHERE r.id=$1 AND NOT r.deactivated AND u.is_active AND NOT u.is_bot
      AND NOT u.is_deleted AND NOT u.is_mirror_dummy AND u.password <> '' AND u.password NOT LIKE '!%'
      AND EXISTS (SELECT 1 FROM zulip.zerver_realmauthenticationmethod m
        WHERE m.realm_id=r.id AND m.name='Email')";

pub(super) struct Recovery {
    pub(super) origin: String,
    pub(super) mail: ActivityPublisher,
    pub(super) password_slots: Arc<Semaphore>,
}

pub(super) fn routes(router: Router<Arc<Login>>) -> Router<Arc<Login>> {
    router
        .route(START, get(request_form).post(send_link))
        .route(SENT, get(sent))
        .route("/accounts/password/reset/{uid}/{token}/", get(link))
        .route(CONFIRM, get(confirm).post(change_password))
        .route(COMPLETE, get(complete))
}

fn recovery(state: &Login) -> &Recovery {
    state
        .native_password_recovery
        .as_ref()
        .expect("registered routes require password recovery")
}

async fn request_form(State(state): State<Arc<Login>>, headers: HeaderMap) -> Response {
    if !native_host(&state, &headers) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    reset_form(&state, &headers, StatusCode::OK)
}

fn reset_form(state: &Login, headers: &HeaderMap, status: StatusCode) -> Response {
    let (token, cookie) = csrf_for_page(&state.sessions, headers);
    let error = if status == StatusCode::BAD_REQUEST {
        r#"<p role="alert">Enter a valid email address.</p>"#
    } else {
        ""
    };
    native_page(
        status,
        "Reset your password",
        &format!(
            r#"{error}<p>Enter the email address you use for this organization.</p>
            <form method="post" action="{START}">
                <input type="hidden" name="csrfmiddlewaretoken" value="{token}">
                <label>Email <input type="email" name="email" autocomplete="email" maxlength="254" required></label>
                <button type="submit">Send reset link</button>
            </form><p><a href="{SHORT_LOGIN}">Back to sign in</a></p>"#
        ),
        cookie,
    )
}

async fn send_link(
    State(state): State<Arc<Login>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request,
) -> Response {
    let (headers, form) = match parse_form(&state, request).await {
        Ok(form) => form,
        Err(status) => return status.into_response(),
    };
    let Some(email) = form
        .post_value("email")
        .map(str::trim)
        .filter(|value| value.len() <= 254 && standard_email(value))
    else {
        return reset_form(&state, &headers, StatusCode::BAD_REQUEST);
    };
    let ip = client_address(peer, &headers);
    match state
        .limiter
        .check_password_reset(&email.to_ascii_lowercase(), ip)
        .await
    {
        Ok(Some(delay)) => {
            let mut response = native_page(
                StatusCode::TOO_MANY_REQUESTS,
                "Too many reset requests",
                &format!(
                    r#"<p>Try again later.</p><p><a href="{START}">Back to password reset</a></p>"#
                ),
                None,
            );
            response.headers_mut().insert(
                header::RETRY_AFTER,
                HeaderValue::from(delay.ceil().max(1.0) as u64),
            );
            return response;
        }
        Ok(None) => {}
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
    let Ok(db) = state.database.client().await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Ok(account) = db
        .query_opt(
            &format!("{ACCOUNT} AND upper(u.delivery_email::text)=upper($2::text)"),
            &[&state.realm_id, &email],
        )
        .await
    else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    if let Some(account) = account {
        match local_password_allowed(&state, &*db, account.get("delivery_email")).await {
            Ok(true) => {}
            Ok(false) => return native_redirect(SENT),
            Err(_) => {
                eprintln!("Could not determine whether an LDAP password is managed");
                return native_redirect(SENT);
            }
        }
        let config = recovery(&state);
        let id = URL_SAFE_NO_PAD.encode(account.get::<_, i32>("id").to_string());
        let Some(now) = timestamp() else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        let token = token_for(&state, &account, now, &base36(now));
        let url = format!("{}{START}{id}/{token}/", config.origin);
        let mail = TextEmail {
            recipient: account.get("delivery_email"),
            subject: "Reset your Zulip password".to_owned(),
            body: format!(
                "Someone requested a password reset for your Zulip account.\n\nTo set a new password, visit:\n{url}\n\nYou can ignore this email if you did not request the change.\n"
            ),
        };
        let job = serde_json::to_value(mail).expect("native mail job is serializable");
        if let Err(error) = config
            .mail
            .publish_durable(native_mail_job::QUEUE, job)
            .await
        {
            eprintln!("Could not queue a native password reset email: {error}");
            // Keep the response uniform across account lookups even when the relay is down.
        }
    }
    native_redirect(SENT)
}

async fn sent(State(state): State<Arc<Login>>, headers: HeaderMap) -> Response {
    if !native_host(&state, &headers) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    native_page(
        StatusCode::OK,
        "Check your email",
        &format!(
            r#"<p>If this organization has an account with that email address, you’ll receive a reset link.</p>
            <p><a href="{SHORT_LOGIN}">Back to sign in</a></p>"#
        ),
        None,
    )
}

async fn link(
    State(state): State<Arc<Login>>,
    Path((uid, token)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    if !native_host(&state, &headers) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    if !link_valid(&state, &uid, &token).await {
        return invalid_link();
    }
    let mut response = native_redirect(CONFIRM);
    response.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&format!(
            "{COOKIE}={uid}.{token}; Secure; HttpOnly; SameSite=Lax; Path=/; Max-Age=900"
        ))
        .expect("validated password reset link fields"),
    );
    response.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
}

async fn confirm(State(state): State<Arc<Login>>, headers: HeaderMap) -> Response {
    if !native_host(&state, &headers) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Some((uid, token)) = browser_link(&headers) else {
        return invalid_link();
    };
    if !link_valid(&state, uid, token).await {
        return invalid_link();
    }
    new_password_form(&state, &headers, StatusCode::OK)
}

async fn change_password(State(state): State<Arc<Login>>, request: Request) -> Response {
    let (headers, form) = match parse_form(&state, request).await {
        Ok(form) => form,
        Err(status) => return status.into_response(),
    };
    let Some((uid, token)) = browser_link(&headers) else {
        return invalid_link();
    };
    let Some(id) = decode_uid(uid) else {
        return invalid_link();
    };
    if !link_valid(&state, uid, token).await {
        return invalid_link();
    }
    let Some(password) = form.post_value("new_password1").filter(|password| {
        (8..=100).contains(&password.chars().count())
            && !password.chars().any(char::is_control)
            && form.post_value("new_password2") == Some(*password)
    }) else {
        return new_password_form(&state, &headers, StatusCode::BAD_REQUEST);
    };
    let Ok(slot) = recovery(&state).password_slots.clone().try_acquire_owned() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let password = password.to_owned();
    let Ok(hash) = tokio::task::spawn_blocking(move || {
        let _slot = slot;
        if zxcvbn::zxcvbn(&password, &[]).guesses() < 10_000 {
            return None;
        }
        hash_password(&password)
    })
    .await
    else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Some(hash) = hash else {
        return new_password_form(&state, &headers, StatusCode::BAD_REQUEST);
    };
    match replace_password(&state, id, token, &hash).await {
        Ok(true) => {
            let mut response = native_redirect(COMPLETE);
            response.headers_mut().append(
                header::SET_COOKIE,
                HeaderValue::from_static("__Host-zulip-password-reset=; Secure; HttpOnly; SameSite=Lax; Path=/; Max-Age=0"),
            );
            response
                .headers_mut()
                .append(header::SET_COOKIE, state.sessions.delete_cookie_header());
            response
        }
        Ok(false) => invalid_link(),
        Err(error) => {
            eprintln!("Could not update a native account password: {error}");
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
    }
}

async fn replace_password(
    state: &Login,
    id: i32,
    token: &str,
    hash: &str,
) -> Result<bool, Box<dyn std::error::Error + Send + Sync>> {
    let mut db = state.database.independent_client().await?;
    let tx = db.transaction().await?;
    let Some(account) = tx
        .query_opt(
            &format!("{ACCOUNT} AND u.id=$2 FOR NO KEY UPDATE OF u FOR SHARE OF r"),
            &[&state.realm_id, &id],
        )
        .await?
    else {
        return Ok(false);
    };
    if !verify_token(state, &account, token)
        || !local_password_allowed(state, &tx, account.get("delivery_email")).await?
    {
        return Ok(false);
    }
    tx.execute(
        "UPDATE zulip.zerver_userprofile SET password=$1 WHERE id=$2",
        &[&hash, &id],
    )
    .await?;
    tx.execute(
        "INSERT INTO zulip.zerver_realmauditlog (
            realm_id, acting_user_id, modified_user_id, event_type, event_time, backfilled, extra_data
         ) VALUES ($1, $2, $2, 122, transaction_timestamp(), false, '{}'::jsonb)",
        &[&state.realm_id, &id],
    ).await?;
    tx.commit().await?;
    Ok(true)
}

fn new_password_form(state: &Login, headers: &HeaderMap, status: StatusCode) -> Response {
    let (token, cookie) = csrf_for_page(&state.sessions, headers);
    let error = if status == StatusCode::BAD_REQUEST {
        r#"<p role="alert">Enter matching passwords with at least 8 characters. Choose a password that is hard to guess.</p>"#
    } else {
        ""
    };
    native_page(
        status,
        "Set a new password",
        &format!(
            r#"{error}<form method="post" action="{CONFIRM}">
                <input type="hidden" name="csrfmiddlewaretoken" value="{token}">
                <label>Password <input type="password" name="new_password1" autocomplete="new-password" minlength="8" maxlength="100" required></label>
                <label>Confirm password <input type="password" name="new_password2" autocomplete="new-password" minlength="8" maxlength="100" required></label>
                <button type="submit">Save password</button>
            </form>"#
        ),
        cookie,
    )
}

async fn complete(State(state): State<Arc<Login>>, headers: HeaderMap) -> Response {
    if !native_host(&state, &headers) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    native_page(
        StatusCode::OK,
        "Password changed",
        &format!(r#"<p><a href="{SHORT_LOGIN}">Sign in with your new password</a></p>"#),
        None,
    )
}

fn invalid_link() -> Response {
    native_page(
        StatusCode::BAD_REQUEST,
        "Password reset link expired",
        &format!(
            r#"<p>This link is invalid, expired, or already used.</p><p><a href="{START}">Request a new link</a></p>"#
        ),
        None,
    )
}

pub(super) async fn parse_form(
    state: &Login,
    request: Request,
) -> Result<(HeaderMap, Form), StatusCode> {
    let (parts, body) = request.into_parts();
    if !native_host(state, &parts.headers) {
        return Err(StatusCode::BAD_REQUEST);
    }
    if !parts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value.split(';').next().is_some_and(|value| {
                value
                    .trim()
                    .eq_ignore_ascii_case("application/x-www-form-urlencoded")
            })
        })
    {
        return Err(StatusCode::UNSUPPORTED_MEDIA_TYPE);
    }
    let bytes = to_bytes(body, 16 * 1024)
        .await
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    let form = Form::from_urlencoded(None, &bytes).map_err(|_| StatusCode::BAD_REQUEST)?;
    WebPostScheme::Https
        .validate(
            &parts.headers,
            state.sessions.unique_csrf_cookie(&parts.headers),
            form.post_value("csrfmiddlewaretoken"),
        )
        .map_err(|_| StatusCode::FORBIDDEN)?;
    Ok((parts.headers, form))
}

fn browser_link(headers: &HeaderMap) -> Option<(&str, &str)> {
    cookie(headers, COOKIE)?.split_once('.')
}

async fn link_valid(state: &Login, uid: &str, token: &str) -> bool {
    let Some(id) = decode_uid(uid) else {
        return false;
    };
    if checked_timestamp(token).is_none() {
        return false;
    }
    let Ok(db) = state.database.client().await else {
        return false;
    };
    let Ok(Some(account)) = db
        .query_opt(&format!("{ACCOUNT} AND u.id=$2"), &[&state.realm_id, &id])
        .await
    else {
        return false;
    };
    verify_token(state, &account, token)
        && local_password_allowed(state, &*db, account.get("delivery_email"))
            .await
            .is_ok_and(|allowed| allowed)
}

async fn local_password_allowed(
    state: &Login,
    database: &(impl GenericClient + Sync),
    email: &str,
) -> Result<bool, Box<dyn std::error::Error + Send + Sync>> {
    match &state.ldap {
        Some(directory) => Ok(!directory
            .manages_password(database, state.realm_id, email)
            .await?),
        None => Ok(true),
    }
}

fn decode_uid(value: &str) -> Option<i32> {
    if value.is_empty() || value.len() > 14 {
        return None;
    }
    let decoded = URL_SAFE_NO_PAD.decode(value).ok()?;
    let decoded = std::str::from_utf8(&decoded).ok()?;
    let id: i32 = decoded.parse().ok()?;
    (id > 0 && decoded == id.to_string()).then_some(id)
}

fn timestamp() -> Option<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_secs()
        .checked_sub(EPOCH)
}

fn base36(mut value: u64) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut digits = Vec::new();
    loop {
        digits.push(char::from(DIGITS[(value % 36) as usize]));
        value /= 36;
        if value == 0 {
            return digits.into_iter().rev().collect();
        }
    }
}

fn checked_timestamp(token: &str) -> Option<(&str, u64)> {
    let (stamp, digest) = token.split_once('-')?;
    if stamp.is_empty()
        || stamp.len() > 13
        || !stamp
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte.is_ascii_lowercase())
        || digest.len() != 32
        || !digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return None;
    }
    let seconds = u64::from_str_radix(stamp, 36).ok()?;
    (timestamp()?.checked_sub(seconds)? <= TIMEOUT).then_some((stamp, seconds))
}

fn verify_token(state: &Login, account: &Row, token: &str) -> bool {
    let Some((stamp, seconds)) = checked_timestamp(token) else {
        return false;
    };
    bool::from(
        token
            .as_bytes()
            .ct_eq(token_for(state, account, seconds, stamp).as_bytes()),
    )
}

fn token_for(state: &Login, account: &Row, seconds: u64, stamp: &str) -> String {
    let payload = format!(
        "{}{}{}{seconds}{}",
        account.get::<_, i32>("id"),
        account.get::<_, &str>("password"),
        account.get::<_, &str>("last_login"),
        account.get::<_, &str>("email"),
    );
    password_reset_token(
        &state.sessions.password_reset_key,
        stamp,
        payload.as_bytes(),
    )
}
