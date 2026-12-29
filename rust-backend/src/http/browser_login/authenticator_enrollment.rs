//! Set up an authenticator and recovery codes for a native browser account.

use std::{error::Error, sync::Arc};

use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use data_encoding::{BASE32_NOPAD, HEXLOWER};
use qrcode::{QrCode, render::svg};
use ring::rand::{SecureRandom, SystemRandom};
use tokio_postgres::{GenericClient, Row, Transaction};
use url::Url;

use super::{
    Login, SHORT_LOGIN, csrf_for_page, native_page,
    native_password_recovery::parse_form,
    native_redirect, native_session,
    second_factor::{self, TOTP_THROTTLED, Verification, verify_device},
};

const ACCOUNT: &str = "/account/two_factor/";
const SETUP: &str = "/account/two_factor/setup/";
const CONFIRM: &str = "/account/two_factor/setup/confirm/";
const BACKUP: &str = "/account/two_factor/backup/tokens/";
const DISABLE: &str = "/account/two_factor/disable/";
const TITLE: &str = "Two-factor authentication";

type SetupError = Box<dyn Error + Send + Sync>;

#[derive(Clone, Copy)]
enum Step {
    Start,
    Confirm,
}

pub(super) fn routes(router: Router<Arc<Login>>) -> Router<Arc<Login>> {
    router
        .route(ACCOUNT, get(overview))
        .route(SETUP, get(overview).post(start))
        .route(CONFIRM, post(confirm))
        .route(BACKUP, get(backup_page).post(regenerate))
        .route(DISABLE, get(disable_page).post(disable))
}

pub(super) async fn enrolled(
    db: &impl GenericClient,
    user: i32,
) -> Result<bool, tokio_postgres::Error> {
    db.query_one(
        "SELECT EXISTS (SELECT FROM zulip.otp_totp_totpdevice
                        WHERE user_id=$1 AND confirmed AND name='default')
             OR EXISTS (SELECT FROM zulip.otp_static_staticdevice WHERE user_id=$1 AND confirmed)
             OR EXISTS (SELECT FROM zulip.two_factor_phonedevice WHERE user_id=$1 AND confirmed)",
        &[&user],
    )
    .await?
    .try_get(0)
}

async fn overview(State(state): State<Arc<Login>>, headers: HeaderMap) -> Response {
    let user = match native_session(&state, &headers).await {
        Ok(Some(user)) => user,
        Ok(None) => return native_redirect(SHORT_LOGIN),
        Err(status) => return status.into_response(),
    };
    let Ok(db) = state.database.client().await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    match enrolled(&*db, user).await {
        Ok(true) => already_enrolled(),
        Ok(false) => {
            let (csrf, cookie) = csrf_for_page(&state.sessions, &headers);
            native_page(
                StatusCode::OK,
                TITLE,
                &format!(
                    r#"<form method="post" action="{SETUP}">
                    <input type="hidden" name="csrfmiddlewaretoken" value="{csrf}">
                    <button type="submit">Set up an authenticator</button>
                    </form>"#
                ),
                cookie,
            )
        }
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

async fn start(State(state): State<Arc<Login>>, request: Request) -> Response {
    change(&state, request, Step::Start).await
}

async fn confirm(State(state): State<Arc<Login>>, request: Request) -> Response {
    change(&state, request, Step::Confirm).await
}

async fn change(state: &Login, request: Request, step: Step) -> Response {
    let (headers, form) = match parse_form(state, request).await {
        Ok(result) => result,
        Err(status) => return status.into_response(),
    };
    let user = match native_session(state, &headers).await {
        Ok(Some(user)) => user,
        Ok(None) => return native_redirect(SHORT_LOGIN),
        Err(status) => return status.into_response(),
    };
    let result = match step {
        Step::Start if form.ignored_parameters(&["csrfmiddlewaretoken"]).is_empty() => {
            setup(state, &headers, user, None).await
        }
        Step::Confirm
            if form
                .ignored_parameters(&["csrfmiddlewaretoken", "device", "otp_token"])
                .is_empty() =>
        {
            let device = form
                .post_value("device")
                .and_then(|device| device.parse::<i32>().ok());
            let token = form.post_value("otp_token");
            match (device, token) {
                (Some(device), Some(token)) => {
                    setup(state, &headers, user, Some((device, token))).await
                }
                _ => return StatusCode::BAD_REQUEST.into_response(),
            }
        }
        _ => return StatusCode::BAD_REQUEST.into_response(),
    };
    result.unwrap_or_else(|_| StatusCode::SERVICE_UNAVAILABLE.into_response())
}

async fn setup(
    state: &Login,
    headers: &HeaderMap,
    user: i32,
    submission: Option<(i32, &str)>,
) -> Result<Response, SetupError> {
    let mut db = state.database.writer().await?;
    let tx = db.transaction().await?;
    let Some(session) = state
        .sessions
        .lock_current_session(&tx, headers, user)
        .await?
    else {
        return Ok(native_redirect(SHORT_LOGIN));
    };
    let Some(account) = lock_account(&tx, user, state.realm_id).await? else {
        return Ok(native_redirect(SHORT_LOGIN));
    };
    if !state
        .sessions
        .current_session_matches_password(&session, account.try_get("password")?)
    {
        return Ok(native_redirect(SHORT_LOGIN));
    }
    if enrolled(&tx, user).await? {
        return Ok(already_enrolled());
    }
    let email: &str = account.try_get("delivery_email")?;

    let Some((requested, token)) = submission else {
        let device = pending_device(&tx, user).await?;
        let (id, key) = begin_device(&tx, user, device).await?;
        tx.commit().await?;
        return setup_form(state, headers, email, (id, &key), None);
    };

    let Some(device) = pending_device(&tx, user).await? else {
        return Ok(native_redirect(SETUP));
    };
    let id: i32 = device.try_get("id")?;
    if requested != id || !device.try_get::<_, bool>("unexpired")? {
        return Ok(native_redirect(SETUP));
    }
    let key: &str = device.try_get("key")?;
    let verified = if device.try_get::<_, bool>("throttled")? {
        None
    } else {
        verify_device(&device, token)?
    };
    let Some((counter, drift)) = verified else {
        if !device.try_get::<_, bool>("throttled")? {
            tx.execute(
                "UPDATE zulip.otp_totp_totpdevice
                 SET throttling_failure_count=least(throttling_failure_count,20)+1,
                     throttling_failure_timestamp=statement_timestamp() WHERE id=$1",
                &[&id],
            )
            .await?;
        }
        tx.commit().await?;
        return setup_form(
            state,
            headers,
            email,
            (id, key),
            Some("This code could not be verified. Try a new code."),
        );
    };
    tx.execute(
        "UPDATE zulip.otp_totp_totpdevice SET confirmed=true, last_t=$2, drift=$3,
                last_used_at=statement_timestamp(), throttling_failure_count=0,
                throttling_failure_timestamp=NULL WHERE id=$1",
        &[&id, &counter, &drift],
    )
    .await?;
    let codes = recovery_codes(&tx, user).await?;
    state
        .sessions
        .record_current_session_factor(&tx, session, Some(format!("otp_totp.totpdevice/{id}")))
        .await?;
    tx.commit().await?;

    Ok(show_codes(&codes))
}

async fn lock_account(
    tx: &Transaction<'_>,
    user: i32,
    realm: i32,
) -> Result<Option<Row>, tokio_postgres::Error> {
    tx.query_opt(
        "SELECT account.delivery_email, account.password FROM zulip.zerver_userprofile account
         JOIN zulip.zerver_realm realm ON realm.id=account.realm_id
         WHERE account.id=$1 AND realm.id=$2 AND account.is_active AND NOT account.is_bot
           AND NOT realm.deactivated FOR NO KEY UPDATE OF account",
        &[&user, &realm],
    )
    .await
}

async fn pending_device(
    tx: &Transaction<'_>,
    user: i32,
) -> Result<Option<Row>, tokio_postgres::Error> {
    tx.query_opt(
        &format!("SELECT id,key,step,t0,digits,tolerance,drift,last_t,{TOTP_THROTTLED},
                coalesce(created_at > statement_timestamp()-interval '10 minutes', false) AS unexpired
            FROM zulip.otp_totp_totpdevice WHERE user_id=$1 AND name='default' AND NOT confirmed
            ORDER BY id DESC LIMIT 1 FOR UPDATE"),
        &[&user],
    ).await
}

async fn begin_device(
    tx: &Transaction<'_>,
    user: i32,
    device: Option<Row>,
) -> Result<(i32, String), SetupError> {
    let key = HEXLOWER.encode(&random_bytes::<20>()?);
    if let Some(device) = device {
        let id: i32 = device.try_get("id")?;
        if device.try_get::<_, bool>("unexpired")? {
            return Ok((id, device.try_get("key")?));
        }
        tx.execute(
            "UPDATE zulip.otp_totp_totpdevice SET key=$2,created_at=statement_timestamp(),
                step=30,t0=0,digits=6,tolerance=1,drift=0,last_t=-1,
                throttling_failure_count=0,throttling_failure_timestamp=NULL WHERE id=$1",
            &[&id, &key],
        )
        .await?;
        return Ok((id, key));
    }
    let id = tx
        .query_one(
            "INSERT INTO zulip.otp_totp_totpdevice
            (name, confirmed, user_id, key, step, t0, digits, tolerance, drift, last_t,
             created_at, throttling_failure_count)
         VALUES ('default',false,$1,$2,30,0,6,1,0,-1,statement_timestamp(),0) RETURNING id",
            &[&user, &key],
        )
        .await?
        .try_get(0)?;
    Ok((id, key))
}

async fn recovery_codes(tx: &Transaction<'_>, user: i32) -> Result<Vec<String>, SetupError> {
    let codes = (0..10)
        .map(|_| random_bytes::<8>().map(|bytes| HEXLOWER.encode(&bytes)))
        .collect::<Result<Vec<_>, _>>()?;
    let id: i32 = if let Some(device) = tx.query_opt(
        "SELECT id FROM zulip.otp_static_staticdevice WHERE user_id=$1 AND confirmed ORDER BY id LIMIT 1 FOR UPDATE",
        &[&user],
    ).await? {
        device.try_get(0)?
    } else {
        tx.query_one(
            "INSERT INTO zulip.otp_static_staticdevice (name, confirmed, user_id, created_at, throttling_failure_count)
             VALUES ('backup',true,$1,statement_timestamp(),0) RETURNING id",
            &[&user],
        ).await?.try_get(0)?
    };
    tx.execute(
        "DELETE FROM zulip.otp_static_statictoken WHERE device_id IN (
            SELECT id FROM zulip.otp_static_staticdevice WHERE user_id=$1 AND confirmed
        )",
        &[&user],
    )
    .await?;
    tx.execute(
        "INSERT INTO zulip.otp_static_statictoken (device_id, token) SELECT $1, token FROM unnest($2::text[]) AS keys(token)",
        &[&id, &codes],
    ).await?;
    Ok(codes)
}

fn random_bytes<const N: usize>() -> Result<[u8; N], SetupError> {
    let mut bytes = [0; N];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| "Could not generate an authentication secret")?;
    Ok(bytes)
}

fn setup_form(
    state: &Login,
    headers: &HeaderMap,
    email: &str,
    (device, hex): (i32, &str),
    message: Option<&str>,
) -> Result<Response, SetupError> {
    let key = BASE32_NOPAD.encode(&HEXLOWER.decode(hex.as_bytes())?);
    let mut uri = Url::parse("otpauth://totp/")?;
    uri.path_segments_mut()
        .map_err(|_| "Invalid authenticator URL")?
        .pop_if_empty()
        .push(&format!("Zulip:{email}"));
    uri.query_pairs_mut()
        .append_pair("secret", &key)
        .append_pair("issuer", "Zulip");
    let qr = QrCode::new(uri.as_str())?
        .render::<svg::Color>()
        .min_dimensions(200, 200)
        .build();
    let (_, svg) = qr.split_once("?>").ok_or("Invalid authenticator QR code")?;

    let (token, cookie) = csrf_for_page(&state.sessions, headers);
    let alert = message.map_or_else(String::new, |text| format!(r#"<p role="alert">{text}</p>"#));
    Ok(native_page(
        if message.is_some() {
            StatusCode::BAD_REQUEST
        } else {
            StatusCode::OK
        },
        TITLE,
        &format!(
            r#"{alert}<p>Scan this QR code with your authenticator app, or enter the setup key manually.</p>
            <div role="img" aria-label="Authenticator setup QR code">{svg}</div>
            <p>Setup key <code id="authenticator-key">{key}</code></p>
            <form method="post" action="{CONFIRM}">
            <input type="hidden" name="csrfmiddlewaretoken" value="{token}">
            <input type="hidden" name="device" value="{device}">
            <label>Verification code <input name="otp_token" autocomplete="one-time-code" inputmode="numeric" required></label>
            <button type="submit">Enable two-factor authentication</button>
            </form>"#
        ),
        cookie,
    ))
}

fn show_codes(codes: &[String]) -> Response {
    let mut list = String::from("<p>Save these one-time recovery codes somewhere safe.</p><ul>");
    for code in codes {
        use std::fmt::Write as _;
        write!(list, "<li><code>{code}</code></li>").expect("write to a string");
    }
    list.push_str(
        r#"</ul><p><a href="/account/two_factor/">Return to two-factor settings</a></p>"#,
    );
    native_page(StatusCode::OK, TITLE, &list, None)
}

fn already_enrolled() -> Response {
    native_page(
        StatusCode::OK,
        TITLE,
        &format!(
            r#"<p>Two-factor authentication is already enabled.</p>
        <p><a href="{BACKUP}">Manage recovery codes</a></p>
        <p><a href="{DISABLE}">Disable two-factor authentication</a></p>
        <p><a href="/">Return to Zulip</a></p>"#
        ),
        None,
    )
}

#[derive(Clone, Copy)]
enum Management {
    Regenerate,
    Disable,
}

async fn backup_page(State(state): State<Arc<Login>>, headers: HeaderMap) -> Response {
    management_page(&state, &headers, Management::Regenerate).await
}

async fn disable_page(State(state): State<Arc<Login>>, headers: HeaderMap) -> Response {
    management_page(&state, &headers, Management::Disable).await
}

async fn regenerate(State(state): State<Arc<Login>>, request: Request) -> Response {
    manage(&state, request, Management::Regenerate).await
}

async fn disable(State(state): State<Arc<Login>>, request: Request) -> Response {
    manage(&state, request, Management::Disable).await
}

async fn management_page(state: &Login, headers: &HeaderMap, action: Management) -> Response {
    let user = match native_session(state, headers).await {
        Ok(Some(user)) => user,
        Ok(None) => return native_redirect(SHORT_LOGIN),
        Err(status) => return status.into_response(),
    };
    let Ok(db) = state.database.client().await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    match enrolled(&*db, user).await {
        Ok(true) => management_form(state, headers, action, false),
        Ok(false) => native_redirect(ACCOUNT),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

fn management_form(
    state: &Login,
    headers: &HeaderMap,
    action: Management,
    invalid: bool,
) -> Response {
    let (csrf, cookie) = csrf_for_page(&state.sessions, headers);
    let (path, label, description) = match action {
        Management::Regenerate => (
            BACKUP,
            "Generate recovery codes",
            "Your existing recovery codes will expire.",
        ),
        Management::Disable => (
            DISABLE,
            "Disable two-factor authentication",
            "This removes your registered authentication devices and recovery codes.",
        ),
    };
    let alert = if invalid {
        r#"<p role="alert">This code could not be verified. Try a new code.</p>"#
    } else {
        ""
    };
    native_page(
        if invalid {
            StatusCode::UNAUTHORIZED
        } else {
            StatusCode::OK
        },
        TITLE,
        &format!(
            r#"<p>{description}</p>{alert}<form method="post" action="{path}">
            <input type="hidden" name="csrfmiddlewaretoken" value="{csrf}">
            <label>Verification or recovery code <input name="otp_token" autocomplete="one-time-code" required></label>
            <button type="submit">{label}</button>
            </form>"#
        ),
        cookie,
    )
}

async fn manage(state: &Login, request: Request, action: Management) -> Response {
    let (headers, form) = match parse_form(state, request).await {
        Ok(result) => result,
        Err(status) => return status.into_response(),
    };
    if !form
        .ignored_parameters(&["csrfmiddlewaretoken", "otp_token"])
        .is_empty()
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let user = match native_session(state, &headers).await {
        Ok(Some(user)) => user,
        Ok(None) => return native_redirect(SHORT_LOGIN),
        Err(status) => return status.into_response(),
    };
    apply_management(state, &headers, user, form.post_value("otp_token"), action)
        .await
        .unwrap_or_else(|_| StatusCode::SERVICE_UNAVAILABLE.into_response())
}

async fn apply_management(
    state: &Login,
    headers: &HeaderMap,
    user: i32,
    token: Option<&str>,
    action: Management,
) -> Result<Response, SetupError> {
    let mut db = state.database.writer().await?;
    let tx = db.transaction().await?;
    let Some(session) = state
        .sessions
        .lock_current_session(&tx, headers, user)
        .await?
    else {
        return Ok(native_redirect(SHORT_LOGIN));
    };
    let Some(account) = lock_account(&tx, user, state.realm_id).await? else {
        return Ok(native_redirect(SHORT_LOGIN));
    };
    if !state
        .sessions
        .current_session_matches_password(&session, account.try_get("password")?)
    {
        return Ok(native_redirect(SHORT_LOGIN));
    }
    let device = match second_factor::verify(&tx, user, token).await? {
        Verification::Verified(device) => device,
        Verification::NotEnrolled => return Ok(native_redirect(ACCOUNT)),
        Verification::Unavailable => return Ok(StatusCode::SERVICE_UNAVAILABLE.into_response()),
        Verification::Invalid | Verification::Required => {
            tx.commit().await?;
            return Ok(management_form(state, headers, action, true));
        }
    };
    match action {
        Management::Regenerate => {
            let codes = recovery_codes(&tx, user).await?;
            state
                .sessions
                .record_current_session_factor(&tx, session, Some(device))
                .await?;
            tx.commit().await?;
            Ok(show_codes(&codes))
        }
        Management::Disable => {
            tx.execute(
                "DELETE FROM zulip.otp_static_statictoken WHERE device_id IN (
                    SELECT id FROM zulip.otp_static_staticdevice WHERE user_id=$1
                )",
                &[&user],
            )
            .await?;
            tx.execute(
                "DELETE FROM zulip.otp_static_staticdevice WHERE user_id=$1",
                &[&user],
            )
            .await?;
            tx.execute(
                "DELETE FROM zulip.otp_totp_totpdevice WHERE user_id=$1",
                &[&user],
            )
            .await?;
            tx.execute(
                "DELETE FROM zulip.two_factor_phonedevice WHERE user_id=$1",
                &[&user],
            )
            .await?;
            state
                .sessions
                .record_current_session_factor(&tx, session, None)
                .await?;
            tx.commit().await?;
            Ok(native_redirect(ACCOUNT))
        }
    }
}
