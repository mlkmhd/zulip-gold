use std::net::SocketAddr;

use axum::{
    Router,
    body::to_bytes,
    extract::{ConnectInfo, Path, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use serde_json::json;
use tokio_postgres::{GenericClient, Row};

use crate::{
    account_identity::standard_email,
    http::{
        browser_external_auth::{BACKEND as EXTERNAL_BACKEND, OidcSignupPolicy, handoff_location},
        browser_ldap,
        browser_login::{DEFAULT_SESSION_AGE, csrf_for_page, native_page, native_redirect},
        csrf::WebPostScheme,
        database::Database,
        invitation_write::{self, confirmation_key},
        locale::Locales,
        message_send::{AttachmentUse, DirectMode, DirectNotice, Input, prepare_send_body},
        rate_limit::client_address,
        session::{EMAIL_BACKEND, cookie},
        user_create_profile::{AccountRole, Identity},
    },
    native_mail_job::{self, TextEmail},
};

use super::{Form, UserReads, subdomain, user_create};

const REGISTER: &str = "/register/";
const REQUEST: &str = "/accounts/home/";
const SENT: &str = "/accounts/send_confirm/";
const ACCEPT: &str = "/accounts/do_confirm/";
const FINISH: &str = "/accounts/finish-registration/";
const CHECKPOINT: &str = "__Host-zulip-signup";
const OIDC_CHECKPOINT: &str = "__Host-zulip-oidc-signup";
const OIDC_NEXT: &str = "__Host-zulip-oidc-signup-next";
pub(in crate::http) const REUSABLE_INVITE: &str = "
    SELECT i.id, i.invited_as, i.include_realm_default_subscriptions
    FROM zulip.confirmation_confirmation c
    JOIN zulip.django_content_type t ON t.id=c.content_type_id
    JOIN zulip.zerver_multiuseinvite i ON i.id=c.object_id AND i.realm_id=c.realm_id
    WHERE c.realm_id=$1 AND c.type=6 AND (c.confirmation_key=$2 OR i.id=$3) AND i.status=0
      AND (c.expiry_date IS NULL OR c.expiry_date >= statement_timestamp())
      AND t.app_label='zerver' AND t.model='multiuseinvite'
      AND i.invited_as IN (100,200,300,400,600)
      AND coalesce(i.welcome_message_custom_text,'')=''
      AND NOT EXISTS (SELECT 1 FROM zulip.zerver_multiuseinvite_groups g WHERE g.multiuseinvite_id=i.id)
      AND NOT EXISTS (SELECT 1 FROM zulip.zerver_multiuseinvite_streams s
          LEFT JOIN zulip.zerver_stream channel ON channel.id=s.stream_id AND channel.realm_id=i.realm_id
          WHERE s.multiuseinvite_id=i.id
            AND (channel.id IS NULL OR channel.invite_only OR channel.deactivated))";
pub(in crate::http) const VALID_REALM: &str = "
    NOT r.deactivated AND NOT r.require_unique_names
    AND r.default_language='en' AND r.default_avatar_source IN ('G','J')
    AND r.signup_announcements_stream_id IS NULL
    AND r.welcome_message_custom_text='' AND r.demo_organization_scheduled_deletion_date IS NULL
    AND r.org_type NOT IN (30,35)";
pub(in crate::http) const EMAIL_AUTH: &str = "EXISTS (
    SELECT 1 FROM zulip.zerver_realmauthenticationmethod m WHERE m.realm_id=r.id AND m.name='Email')";
const LDAP_AUTH: &str = "EXISTS (
    SELECT 1 FROM zulip.zerver_realmauthenticationmethod m WHERE m.realm_id=r.id AND m.name='LDAP')";
const SIGNUP_AUTH: &str = "EXISTS (
    SELECT 1 FROM zulip.zerver_realmauthenticationmethod m
    WHERE m.realm_id=r.id AND m.name IN ('Email','LDAP'))";

fn method_available(ldap_configured: bool) -> &'static str {
    if ldap_configured {
        SIGNUP_AUTH
    } else {
        EMAIL_AUTH
    }
}

fn root_directory_configured(state: &UserReads) -> bool {
    state
        .ldap_directory
        .as_ref()
        .is_some_and(|directory| directory.configured_for(""))
}
fn directory_name_configured(state: &UserReads) -> bool {
    state
        .ldap_directory
        .as_deref()
        .is_some_and(browser_ldap::Directory::maps_full_name)
}
const SIGNUP: &str = "
    SELECT p.id, p.email, p.invited_as, p.include_realm_default_subscriptions,
           p.referred_by_id, p.notify_referrer_on_join
    FROM zulip.confirmation_confirmation c
    JOIN zulip.django_content_type t ON t.id=c.content_type_id
    JOIN zulip.zerver_preregistrationuser p ON p.id=c.object_id
    JOIN zulip.zerver_realm r ON r.id=p.realm_id
    WHERE c.realm_id=$1 AND c.confirmation_key=$2
      AND (c.expiry_date IS NULL OR c.expiry_date >= statement_timestamp())
      AND p.realm_id=$1 AND p.status=0
      AND t.app_label='zerver' AND t.model='preregistrationuser'
      AND p.created_user_id IS NULL
      AND NOT p.realm_creation AND NOT p.is_realm_importer
      AND p.password_required AND p.external_auth_id IS NULL
      AND ((c.type=1 AND NOT r.invite_required AND c.expiry_date IS NOT NULL
              AND p.referred_by_id IS NULL AND p.multiuse_invite_id IS NULL AND p.invited_as=400
              AND p.include_realm_default_subscriptions
              AND NOT EXISTS (SELECT 1 FROM zulip.zerver_preregistrationuser i
                  JOIN zulip.confirmation_confirmation invite ON invite.object_id=i.id
                    AND invite.content_type_id=c.content_type_id AND invite.type=2
                    AND invite.realm_id=r.id
                    AND (invite.expiry_date IS NULL OR invite.expiry_date >= statement_timestamp())
                  WHERE i.realm_id=r.id AND upper(i.email::text)=upper(p.email::text)
                    AND i.status=0 AND i.referred_by_id IS NOT NULL))
          OR (((c.type=2 AND p.multiuse_invite_id IS NULL
                  AND EXISTS (SELECT 1 FROM zulip.zerver_userprofile u WHERE u.id=p.referred_by_id
                      AND u.realm_id=r.id AND NOT u.is_bot))
                OR (c.type=1 AND c.expiry_date IS NOT NULL AND p.referred_by_id IS NULL
                  AND EXISTS (SELECT 1 FROM zulip.zerver_multiuseinvite i
                      WHERE i.id=p.multiuse_invite_id AND i.realm_id=r.id)))
              AND p.invited_as IN (100,200,300,400,600)
              AND NOT p.full_name_validated AND coalesce(p.welcome_message_custom_text,'')=''
              AND NOT EXISTS (SELECT 1 FROM zulip.zerver_preregistrationuser_streams s
                  LEFT JOIN zulip.zerver_stream channel ON channel.id=s.stream_id AND channel.realm_id=r.id
                  WHERE s.preregistrationuser_id=p.id
                    AND (channel.id IS NULL OR channel.invite_only OR channel.deactivated))
              AND NOT EXISTS (SELECT 1 FROM zulip.zerver_preregistrationuser_groups g
                  WHERE g.preregistrationuser_id=p.id)))";

const IMPORTED_OWNER_SIGNUP: &str = "
    SELECT p.id, p.email, p.invited_as, p.include_realm_default_subscriptions,
           p.referred_by_id, p.notify_referrer_on_join, registration.id AS registration_id
    FROM zulip.confirmation_confirmation c
    JOIN zulip.django_content_type t ON t.id=c.content_type_id
    JOIN zulip.zerver_preregistrationuser p ON p.id=c.object_id AND p.realm_id=c.realm_id
    JOIN zulip.zerver_realm r ON r.id=p.realm_id
    JOIN zulip.zerver_preregistrationrealm registration
      ON registration.created_realm_id=r.id AND registration.string_id=r.string_id
    WHERE r.id=$1 AND c.confirmation_key=$2 AND c.type=1
      AND c.expiry_date >= statement_timestamp()
      AND t.app_label='zerver' AND t.model='preregistrationuser'
      AND p.status=0 AND p.created_user_id IS NULL AND NOT p.realm_creation AND p.is_realm_importer
      AND p.invited_as=100 AND p.password_required AND p.external_auth_id IS NULL
      AND p.referred_by_id IS NULL AND p.multiuse_invite_id IS NULL AND NOT p.notify_referrer_on_join
      AND p.include_realm_default_subscriptions
      AND NOT p.full_name_validated AND coalesce(p.welcome_message_custom_text,'')=''
      AND NOT EXISTS (SELECT FROM zulip.zerver_preregistrationuser_streams s WHERE s.preregistrationuser_id=p.id)
      AND NOT EXISTS (SELECT FROM zulip.zerver_preregistrationuser_groups g WHERE g.preregistrationuser_id=p.id)
      AND registration.status=0 AND registration.created_user_id IS NULL
      AND upper(registration.email::text)=upper(p.email::text)
      AND registration.data_import_metadata @> '{\"need_select_realm_owner\":true,\"import_from\":\"slack\"}'::jsonb
      AND NOT (registration.data_import_metadata @> '{\"is_import_work_queued\":true}'::jsonb)
      AND registration.data_import_metadata->>'user_activation_url'=$3
      AND NOT EXISTS (SELECT FROM zulip.zerver_preregistrationrealm other
          WHERE other.created_realm_id=r.id AND other.id<>registration.id)";

pub(in crate::http) const EMAIL_INVITATION: &str = "
    SELECT p.id, p.invited_as, p.include_realm_default_subscriptions,
           p.referred_by_id, p.notify_referrer_on_join,
           (p.invited_as IN (100,200,300,400,600) AND p.password_required
               AND NOT p.full_name_validated AND coalesce(p.welcome_message_custom_text,'')=''
               AND NOT EXISTS (SELECT FROM zulip.zerver_preregistrationuser_groups g
                               WHERE g.preregistrationuser_id=p.id)
               AND NOT EXISTS (SELECT FROM zulip.zerver_preregistrationuser_streams streams
                   LEFT JOIN zulip.zerver_stream channel ON channel.id=streams.stream_id AND channel.realm_id=p.realm_id
                   WHERE streams.preregistrationuser_id=p.id
                      AND (channel.id IS NULL OR channel.invite_only OR channel.deactivated))
           ) AS supported
    FROM zulip.zerver_preregistrationuser p
    JOIN zulip.confirmation_confirmation confirm ON confirm.object_id=p.id
      AND confirm.realm_id=p.realm_id AND confirm.type=2
    JOIN zulip.django_content_type t ON t.id=confirm.content_type_id
    JOIN zulip.zerver_userprofile inviter ON inviter.id=p.referred_by_id AND inviter.realm_id=p.realm_id
    WHERE p.realm_id=$1 AND upper(p.email)=upper($2) AND ($3::bigint IS NULL OR p.id=$3)
      AND p.status=0 AND p.created_user_id IS NULL AND p.multiuse_invite_id IS NULL
      AND NOT p.realm_creation AND NOT p.is_realm_importer AND p.external_auth_id IS NULL
      AND NOT inviter.is_bot AND t.app_label='zerver' AND t.model='preregistrationuser'
      AND (confirm.expiry_date IS NULL OR confirm.expiry_date >= statement_timestamp())
    ORDER BY p.invited_at DESC,p.id DESC LIMIT 1";

const OIDC_SIGNUP: &str = "
    SELECT p.id, p.email, p.invited_as, p.include_realm_default_subscriptions,
           p.referred_by_id, p.notify_referrer_on_join, p.external_auth_id, p.multiuse_invite_id,
           CASE WHEN p.full_name_validated THEN p.full_name ELSE '' END AS verified_name
    FROM zulip.confirmation_confirmation c
    JOIN zulip.django_content_type t ON t.id=c.content_type_id
    JOIN zulip.zerver_preregistrationuser p ON p.id=c.object_id AND p.realm_id=c.realm_id
    JOIN zulip.zerver_realm r ON r.id=p.realm_id
    WHERE c.realm_id=$1 AND c.confirmation_key=$2 AND c.type=1
      AND c.expiry_date >= statement_timestamp()
      AND t.app_label='zerver' AND t.model='preregistrationuser'
      AND p.status=0 AND p.created_user_id IS NULL AND NOT p.realm_creation AND NOT p.is_realm_importer
      AND NOT p.password_required AND p.external_auth_method_name=$3
      AND (p.external_auth_id IS NOT NULL)=$4
      AND ($5::text IS NULL OR EXISTS (
         SELECT FROM zulip.zerver_realmauthenticationmethod m
         WHERE m.realm_id=r.id AND m.name=$5))
      AND (
          (p.referred_by_id IS NULL AND p.multiuse_invite_id IS NULL AND NOT r.invite_required
              AND p.invited_as=400 AND p.include_realm_default_subscriptions)
          OR (p.referred_by_id IS NULL AND p.multiuse_invite_id IS NOT NULL
              AND p.invited_as IN (100,200,300,400,600))
          OR (p.referred_by_id IS NOT NULL AND p.multiuse_invite_id IS NULL
              AND p.invited_as IN (100,200,300,400,600)))";

pub(in crate::http) fn routes(router: Router<UserReads>) -> Router<UserReads> {
    router
        .route(REGISTER, get(form).post(request_confirmation))
        .route(REQUEST, get(form).post(request_confirmation))
        .route("/join/{key}/", get(join_form).post(join_request))
        .route(SENT, get(sent))
        .route("/accounts/do_confirm/{key}", get(accept))
        .route(FINISH, get(finish).post(create))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SignupRealm {
    Password,
    External,
    ImportedOwner,
}

struct Realm<'a> {
    id: i32,
    origin: &'a str,
    auth_methods: Vec<String>,
    import_owner_only: bool,
}

impl Realm<'_> {
    fn allows(&self, policy: &OidcSignupPolicy) -> bool {
        self.id == policy.realm
            && policy
                .auth_method
                .is_none_or(|method| self.auth_methods.iter().any(|enabled| enabled == method))
    }
}

pub(in crate::http) async fn public_signup_available(
    database: &Database,
    realm: i32,
    disposable_domains: bool,
    generated_avatars: bool,
    welcome_delivery: bool,
    ldap_configured: bool,
    (oidc_configured, providers): (bool, &[&str]),
) -> bool {
    let methods = method_available(ldap_configured);
    let Ok(db) = database.client().await else {
        return false;
    };
    db.query_opt(
        &format!(
            "SELECT 1 FROM zulip.zerver_realm r WHERE r.id=$1
                  AND {VALID_REALM} AND NOT r.invite_required
                  AND ((r.string_id='' AND {methods}) OR $5 OR EXISTS (
                    SELECT FROM zulip.zerver_realmauthenticationmethod m
                    WHERE m.realm_id=r.id AND m.name=ANY($6)))
                  AND (r.emails_restricted_to_domains OR NOT r.disallow_disposable_email_addresses OR $2)
                  AND (r.default_avatar_source='G' OR $3) AND (NOT r.send_welcome_emails OR $4)"
        ),
            &[&realm, &disposable_domains, &generated_avatars, &welcome_delivery,
              &oidc_configured, &providers],
    )
    .await
    .is_ok_and(|row| row.is_some())
}

async fn realm<'a>(
    state: &'a UserReads,
    headers: &HeaderMap,
    public: bool,
) -> Result<Option<Realm<'a>>, StatusCode> {
    realm_for(state, headers, public, SignupRealm::Password).await
}

async fn realm_for<'a>(
    state: &'a UserReads,
    headers: &HeaderMap,
    public: bool,
    signup: SignupRealm,
) -> Result<Option<Realm<'a>>, StatusCode> {
    let Some(policy) = &state.user_create_policy else {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    };
    let Some(realm_subdomain) = subdomain(headers, &state.external_host) else {
        return Ok(None);
    };
    if !policy.public_signup_enabled()
        || (signup == SignupRealm::Password && !realm_subdomain.is_empty())
    {
        return Ok(None);
    }
    let urls = &state
        .scheduled_writes
        .as_ref()
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?
        .realm_urls;
    let db = state
        .database
        .client()
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let methods = if signup == SignupRealm::External {
        if state.external_signup.is_empty() {
            return Ok(None);
        }
        "TRUE"
    } else {
        method_available(root_directory_configured(state))
    };
    let Some(row) = db
        .query_opt(
            &format!(
                "SELECT r.id, ARRAY(SELECT m.name::text FROM zulip.zerver_realmauthenticationmethod m
                                    WHERE m.realm_id=r.id) AS auth_methods
                 FROM zulip.zerver_realm r WHERE r.string_id=$5 AND {VALID_REALM} AND {methods}
                   AND (NOT $1 OR NOT r.invite_required)
                   AND (r.emails_restricted_to_domains OR NOT r.disallow_disposable_email_addresses OR $2)
                   AND (r.default_avatar_source='G' OR $3) AND (NOT r.send_welcome_emails OR $4)"
            ),
            &[&public, &policy.checks_disposable_domains(), &policy.supports_generated_avatars(),
              &policy.supports_welcome_delivery(), &realm_subdomain],
        )
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
    else {
        return Ok(None);
    };
    let id = row.get("id");
    let Some(origin) = urls.get(&id) else {
        return Ok(None);
    };
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok());
    if host != origin.strip_prefix("https://") {
        return Ok(None);
    }
    let realm = Realm {
        id,
        origin,
        auth_methods: row.get("auth_methods"),
        import_owner_only: signup == SignupRealm::ImportedOwner,
    };
    Ok((signup != SignupRealm::External
        || state
            .external_signup
            .iter()
            .any(|policy| realm.allows(policy)))
    .then_some(realm))
}

fn available(result: Result<Option<Realm<'_>>, StatusCode>) -> Result<Realm<'_>, StatusCode> {
    result?.ok_or(StatusCode::NOT_FOUND)
}

async fn form(State(state): State<UserReads>, headers: HeaderMap) -> Response {
    match available(realm(&state, &headers, true).await) {
        Ok(realm) => email_form(
            &state,
            &headers,
            StatusCode::OK,
            REQUEST,
            &external_registration_links(&state, &realm, None),
        ),
        Err(StatusCode::NOT_FOUND) => {
            let realm =
                match available(realm_for(&state, &headers, true, SignupRealm::External).await) {
                    Ok(realm) => realm,
                    Err(status) => return status.into_response(),
                };
            let links = external_registration_links(&state, &realm, None);
            native_page(
                StatusCode::OK,
                "Create an account",
                &format!(r#"{links}<p><a href="/login/">Sign in</a></p>"#),
                None,
            )
        }
        Err(status) => status.into_response(),
    }
}

async fn join_form(
    State(state): State<UserReads>,
    Path(key): Path<String>,
    headers: HeaderMap,
) -> Response {
    if !valid_key(&key) {
        return invalid_link();
    }
    let (realm, password) = match invited_realm(&state, &headers).await {
        Ok(realm) => realm,
        Err(status) => return status.into_response(),
    };
    let Ok(db) = state.database.client().await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    match db
        .query_opt(REUSABLE_INVITE, &[&realm.id, &key, &None::<i64>])
        .await
    {
        Ok(Some(_)) => {
            let links = external_registration_links(&state, &realm, Some(&key));
            if password {
                email_form(
                    &state,
                    &headers,
                    StatusCode::OK,
                    &format!("/join/{key}/"),
                    &links,
                )
            } else {
                native_page(StatusCode::OK, "Create an account", &links, None)
            }
        }
        Ok(None) => invalid_link(),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

fn email_form(
    state: &UserReads,
    headers: &HeaderMap,
    status: StatusCode,
    action: &str,
    links: &str,
) -> Response {
    let Some(sessions) = &state.sessions else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let (token, cookie) = csrf_for_page(sessions, headers);
    let error = if status == StatusCode::BAD_REQUEST {
        r#"<p role="alert">Enter a valid email address.</p>"#
    } else {
        ""
    };
    native_page(
        status,
        "Create an account",
        &format!(
            r#"{error}<form method="post" action="{action}">
                <input type="hidden" name="csrfmiddlewaretoken" value="{token}">
                <label>Email <input type="email" name="email" autocomplete="email" maxlength="254" required></label>
                <button type="submit">Send confirmation link</button>
            </form>{links}<p><a href="/login/">Sign in</a></p>"#
        ),
        cookie,
    )
}

fn external_registration_links(
    state: &UserReads,
    realm: &Realm<'_>,
    invitation: Option<&str>,
) -> String {
    let query = invitation.map_or_else(String::new, |key| format!("?multiuse_object_key={key}"));
    state
        .external_signup
        .iter()
        .filter(|policy| realm.allows(policy))
        .map(|policy| {
            format!(
                r#"<p><a href="{}{query}">Register with {}</a></p>"#,
                policy.path, policy.label,
            )
        })
        .collect()
}

async fn request_confirmation(
    State(state): State<UserReads>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request,
) -> Response {
    send_confirmation(&state, peer, request, None).await
}

async fn join_request(
    State(state): State<UserReads>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(key): Path<String>,
    request: Request,
) -> Response {
    if !valid_key(&key) {
        return invalid_link();
    }
    send_confirmation(&state, peer, request, Some(&key)).await
}

async fn send_confirmation(
    state: &UserReads,
    peer: SocketAddr,
    request: Request,
    invite: Option<&str>,
) -> Response {
    let realm = match available(realm(state, request.headers(), invite.is_none()).await) {
        Ok(realm) => realm,
        Err(status) => return status.into_response(),
    };
    let (headers, form) = match parse_form(state, request).await {
        Ok(values) => values,
        Err(status) => return status.into_response(),
    };
    let join_action = invite.map(|key| format!("/join/{key}/"));
    let action = join_action.as_deref().unwrap_or(REQUEST);
    let Some(email) = form
        .post_value("email")
        .map(str::trim)
        .filter(|value| value.len() <= 254 && standard_email(value))
    else {
        let links = external_registration_links(state, &realm, invite);
        return email_form(state, &headers, StatusCode::BAD_REQUEST, action, &links);
    };
    let Some(limiter) = state.rate_limiter.as_ref() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    match limiter
        .check_signup_email(&email.to_ascii_lowercase(), client_address(peer, &headers))
        .await
    {
        Ok(Some(delay)) => {
            let mut response = native_page(
                StatusCode::TOO_MANY_REQUESTS,
                "Too many signup requests",
                &format!(r#"<p>Try again later.</p><p><a href="{action}">Back to signup</a></p>"#),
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
    let confirmation = match request_signup_key(state, realm.id, email, invite).await {
        Ok(SignupKey::Key(key)) => Some(key),
        Ok(SignupKey::Skipped) => None,
        Ok(SignupKey::InvalidInvitation) => return invalid_link(),
        Err(error) => {
            eprintln!("Could not prepare native account signup: {error}");
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
    };
    if let Some(key) = confirmation {
        let Some(activity) = &state.activity else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        let url = format!("{}{ACCEPT}{key}", realm.origin);
        let mail = TextEmail {
            recipient: email.to_owned(),
            subject: "Confirm your Zulip email address".to_owned(),
            body: format!(
                "To create your Zulip account, confirm your email address:\n\n{url}\n\nYou can ignore this message if you did not sign up.\n"
            ),
        };
        let job = serde_json::to_value(mail).expect("native mail job is serializable");
        if let Err(error) = activity.publish_durable(native_mail_job::QUEUE, job).await {
            eprintln!("Could not queue a native registration email: {error}");
        }
    }
    native_redirect(SENT)
}

enum SignupKey {
    Key(String),
    Skipped,
    InvalidInvitation,
}

async fn request_signup_key(
    state: &UserReads,
    realm: i32,
    email: &str,
    invite: Option<&str>,
) -> Result<SignupKey, Box<dyn std::error::Error + Send + Sync>> {
    let policy = state
        .user_create_policy
        .as_ref()
        .ok_or("signup requires account creation")?;
    let mut db = state.database.writer().await?;
    let tx = db.transaction().await?;
    tx.query_one(
        "SELECT pg_advisory_xact_lock($1, hashtext(lower($2::text)))",
        &[&realm, &email],
    )
    .await?;
    let methods = method_available(root_directory_configured(state));
    if tx
        .query_opt(
            &format!(
                "SELECT r.id FROM zulip.zerver_realm r WHERE r.id=$1 AND {VALID_REALM} AND {methods}
            AND ($2 OR NOT r.invite_required) AND (r.default_avatar_source='G' OR $3)
            AND (NOT r.send_welcome_emails OR $4) FOR SHARE OF r"
            ),
            &[
                &realm,
                &invite.is_some(),
                &policy.supports_generated_avatars(),
                &policy.supports_welcome_delivery(),
            ],
        )
        .await?
        .is_none()
    {
        return Ok(SignupKey::Skipped);
    }
    let (invite_id, role, include_defaults): (Option<i64>, i16, bool) = if let Some(key) = invite {
        let Some(row) = tx
            .query_opt(REUSABLE_INVITE, &[&realm, &key, &None::<i64>])
            .await?
        else {
            return Ok(SignupKey::InvalidInvitation);
        };
        (
            Some(row.get("id")),
            row.get("invited_as"),
            row.get("include_realm_default_subscriptions"),
        )
    } else {
        (None, 400, true)
    };
    let Some(settings) = tx.query_opt(
        "SELECT t.id FROM zulip.zerver_realm r CROSS JOIN zulip.django_content_type t
            WHERE r.id=$1 AND t.app_label='zerver' AND t.model='preregistrationuser'
              AND NOT EXISTS (SELECT 1 FROM zulip.zerver_userprofile u
                   WHERE u.realm_id=r.id AND upper(u.delivery_email::text)=upper($2::text))
              AND NOT EXISTS (SELECT 1 FROM zulip.zerver_preregistrationuser i
                   JOIN zulip.confirmation_confirmation c ON c.object_id=i.id AND c.realm_id=r.id
                       AND c.content_type_id=t.id AND c.type IN (1,2)
                       AND (c.expiry_date IS NULL OR c.expiry_date >= statement_timestamp())
                   WHERE i.realm_id=r.id AND upper(i.email::text)=upper($2::text)
                     AND i.status=0 AND (i.referred_by_id IS NOT NULL OR
                        (i.multiuse_invite_id IS NOT NULL AND i.multiuse_invite_id IS DISTINCT FROM $3)))",
        &[&realm, &email, &invite_id],
    ).await? else {
        return Ok(SignupKey::Skipped);
    };
    let content_type: i32 = settings.get(0);
    if policy.check_realm_email(&tx, realm, email).await?.is_none() {
        return Ok(SignupKey::Skipped);
    }
    let previous = tx
        .query_opt(
            "SELECT c.id FROM zulip.confirmation_confirmation c
         JOIN zulip.zerver_preregistrationuser p ON p.id=c.object_id
         WHERE c.realm_id=$1 AND p.realm_id=$1 AND c.type=1 AND c.content_type_id=$3
           AND upper(p.email::text)=upper($2::text) AND p.status=0 AND p.created_user_id IS NULL
           AND p.referred_by_id IS NULL AND p.multiuse_invite_id IS NOT DISTINCT FROM $4 AND NOT p.realm_creation
           AND p.password_required AND p.invited_as=$5 AND p.include_realm_default_subscriptions=$6
           AND p.external_auth_id IS NULL
         ORDER BY c.id DESC LIMIT 1 FOR UPDATE OF c, p",
            &[&realm, &email, &content_type, &invite_id, &role, &include_defaults],
        )
        .await?;
    let key = confirmation_key();
    if let Some(previous) = previous {
        let confirmation: i64 = previous.get(0);
        tx.execute(
            "UPDATE zulip.confirmation_confirmation SET confirmation_key=$1,
                 date_sent=transaction_timestamp(), expiry_date=transaction_timestamp() + interval '1 day'
             WHERE id=$2",
            &[&key, &confirmation],
        ).await?;
    } else {
        let signup: i64 = tx.query_one(
            "INSERT INTO zulip.zerver_preregistrationuser
                 (email, full_name, full_name_validated, notify_referrer_on_join, invited_at,
                  realm_creation, password_required, status, invited_as, include_realm_default_subscriptions,
                  realm_id, is_realm_importer, multiuse_invite_id)
             VALUES ($1, '', false, false, transaction_timestamp(), false, true, 0, $4, $5, $2, false, $3)
             RETURNING id",
            &[&email, &realm, &invite_id, &role, &include_defaults],
        ).await?.get(0);
        if let Some(invite_id) = invite_id {
            tx.execute(
                "INSERT INTO zulip.zerver_preregistrationuser_streams (preregistrationuser_id,stream_id)
                 SELECT $1, stream_id FROM zulip.zerver_multiuseinvite_streams WHERE multiuseinvite_id=$2",
                &[&signup, &invite_id],
            ).await?;
        }
        tx.execute(
            "INSERT INTO zulip.confirmation_confirmation
                (object_id,date_sent,confirmation_key,content_type_id,type,realm_id,expiry_date)
             VALUES ($1,transaction_timestamp(),$2,$3,1,$4,transaction_timestamp() + interval '1 day')",
            &[&signup, &key, &content_type, &realm],
        ).await?;
    }
    tx.commit().await?;
    Ok(SignupKey::Key(key))
}

async fn sent(State(state): State<UserReads>, headers: HeaderMap) -> Response {
    if let Err(status) = available(realm(&state, &headers, false).await) {
        return status.into_response();
    }
    native_page(
        StatusCode::OK,
        "Check your email",
        "<p>If this email address can be used to sign up, you’ll receive a confirmation link.</p>",
        None,
    )
}

async fn accept(
    State(state): State<UserReads>,
    Path(key): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (realm, password) = match confirmed_realm(&state, &headers, &key).await {
        Ok(realm) => realm,
        Err(status) => return status.into_response(),
    };
    if !valid_key(&key) || !key_exists(&state, &realm, &key).await {
        return invalid_link();
    }
    if !password
        && !signup_address(&state, &realm, &key)
            .await
            .is_ok_and(|signup| signup.is_some_and(|(_, _, direct)| direct))
    {
        return invalid_link();
    }
    let mut response = checkpoint_response(CHECKPOINT, OIDC_CHECKPOINT, &key);
    response
        .headers_mut()
        .append(header::SET_COOKIE, checkpoint_cookie(OIDC_NEXT, "", 0));
    response
}

async fn invited_realm<'a>(
    state: &'a UserReads,
    headers: &HeaderMap,
) -> Result<(Realm<'a>, bool), StatusCode> {
    match available(realm(state, headers, false).await) {
        Ok(realm) => Ok((realm, true)),
        Err(StatusCode::NOT_FOUND) => Ok((
            available(realm_for(state, headers, false, SignupRealm::External).await)?,
            false,
        )),
        Err(status) => Err(status),
    }
}

async fn confirmed_realm<'a>(
    state: &'a UserReads,
    headers: &HeaderMap,
    key: &str,
) -> Result<(Realm<'a>, bool), StatusCode> {
    let previous = invited_realm(state, headers).await;
    match &previous {
        Ok((_, true)) => return previous,
        Err(status) if *status != StatusCode::NOT_FOUND => return previous,
        _ => {}
    }
    if valid_key(key)
        && let Ok(Some(realm)) = realm_for(state, headers, false, SignupRealm::ImportedOwner).await
        && key_exists(state, &realm, key).await
    {
        return Ok((realm, true));
    }
    previous
}

pub(in crate::http) fn oidc_checkpoint(provider: &str, key: &str, next: &str) -> Response {
    let mut response =
        checkpoint_response(OIDC_CHECKPOINT, CHECKPOINT, &format!("{provider}.{key}"));
    response
        .headers_mut()
        .append(header::SET_COOKIE, checkpoint_cookie(OIDC_NEXT, next, 900));
    response
}

fn checkpoint_response(name: &str, other: &str, key: &str) -> Response {
    let mut response = native_redirect(FINISH);
    response
        .headers_mut()
        .append(header::SET_COOKIE, checkpoint_cookie(name, key, 900));
    response
        .headers_mut()
        .append(header::SET_COOKIE, checkpoint_cookie(other, "", 0));
    response.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
}

fn checkpoint_cookie(name: &str, key: &str, age: u32) -> HeaderValue {
    HeaderValue::from_str(&format!(
        "{name}={key}; Secure; HttpOnly; SameSite=Lax; Path=/; Max-Age={age}"
    ))
    .expect("validated confirmation key")
}

fn registration_checkpoint<'a, 'b>(
    state: &'b UserReads,
    headers: &'a HeaderMap,
) -> Option<(&'a str, Option<&'b OidcSignupPolicy>)> {
    if let Some(checkpoint) = cookie(headers, OIDC_CHECKPOINT) {
        // Preserve confirmations from deployments that issued only OpenID Connect checkpoints.
        let (provider, key) = checkpoint.split_once('.').unwrap_or(("oidc", checkpoint));
        let policy = state
            .external_signup
            .iter()
            .find(|policy| policy.provider == provider)?;
        return valid_key(key).then_some((key, Some(policy)));
    }
    cookie(headers, CHECKPOINT)
        .filter(|key| valid_key(key))
        .map(|key| (key, None))
}

async fn finish(State(state): State<UserReads>, headers: HeaderMap) -> Response {
    let checkpoint = registration_checkpoint(&state, &headers);
    let is_oidc = checkpoint.is_some_and(|(_, oidc)| oidc.is_some());
    let selected_realm = if is_oidc {
        available(realm_for(&state, &headers, false, SignupRealm::External).await)
            .map(|realm| (realm, false))
    } else {
        confirmed_realm(&state, &headers, checkpoint.map_or("", |(key, _)| key)).await
    };
    let (realm, password) = match selected_realm {
        Ok(value) => value,
        Err(status) => return status.into_response(),
    };
    let Some((key, oidc)) = checkpoint else {
        return invalid_link();
    };
    if let Some(oidc) = oidc {
        return if let Some(name) = external_registration_name(&state, realm.id, key, oidc).await {
            oidc_form(&state, &headers, StatusCode::OK, &name)
        } else {
            invalid_link()
        };
    }
    let (directory_login, direct) = match signup_address(&state, &realm, key).await {
        Ok(Some((_, directory_login, direct))) => (directory_login, direct),
        Ok(None) => return invalid_link(),
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    let links = if direct {
        external_registration_links(&state, &realm, None)
    } else {
        String::new()
    };
    if password {
        password_form(&state, &headers, StatusCode::OK, directory_login, &links)
    } else if !links.is_empty() {
        native_page(StatusCode::OK, "Finish creating your account", &links, None)
    } else {
        invalid_link()
    }
}

async fn create(State(state): State<UserReads>, request: Request) -> Response {
    let checkpoint = registration_checkpoint(&state, request.headers());
    let is_oidc = checkpoint.is_some_and(|(_, oidc)| oidc.is_some());
    let selected_realm = if is_oidc {
        available(realm_for(&state, request.headers(), false, SignupRealm::External).await)
    } else {
        confirmed_realm(
            &state,
            request.headers(),
            checkpoint.map_or("", |(key, _)| key),
        )
        .await
        .and_then(|(realm, password)| password.then_some(realm).ok_or(StatusCode::NOT_FOUND))
    };
    let realm = match selected_realm {
        Ok(realm) => realm,
        Err(status) => return status.into_response(),
    };
    let Some((key, oidc)) = checkpoint else {
        return invalid_link();
    };
    let key = key.to_owned();
    let (headers, form) = match parse_form(&state, request).await {
        Ok(values) => values,
        Err(status) => return status.into_response(),
    };
    let key = key.as_str();
    let directory = if oidc.is_some() {
        None
    } else {
        match check_directory_signup(&state, &realm, key, &form).await {
            Ok(DirectorySignup::Unmanaged) => None,
            Ok(DirectorySignup::Authenticated(identity)) => Some(identity),
            Ok(DirectorySignup::Invalid) => {
                return if key_exists(&state, &realm, key).await {
                    password_form(&state, &headers, StatusCode::BAD_REQUEST, true, "")
                } else {
                    invalid_link()
                };
            }
            Ok(DirectorySignup::RateLimited(seconds)) => {
                let mut response =
                    password_form(&state, &headers, StatusCode::TOO_MANY_REQUESTS, true, "");
                response.headers_mut().insert(
                    header::RETRY_AFTER,
                    HeaderValue::from(seconds.ceil().max(1.0) as u64),
                );
                return response;
            }
            Err(error) => {
                eprintln!(
                    "Could not verify directory signup for organization {}: {error}",
                    realm.id
                );
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
        }
    };
    match finish_signup(&state, &realm, key, &form, directory.as_ref(), oidc).await {
        Ok(Some(cookies)) => {
            let redirect = if oidc.is_some() {
                cookie(&headers, OIDC_NEXT).and_then(|path| handoff_location(realm.origin, path))
            } else {
                None
            };
            let mut response = native_redirect(redirect.as_deref().unwrap_or("/"));
            if oidc.is_some() {
                response
                    .headers_mut()
                    .append(header::SET_COOKIE, checkpoint_cookie(OIDC_NEXT, "", 0));
            }
            for cookie in cookies {
                response.headers_mut().append(header::SET_COOKIE, cookie);
            }
            response.headers_mut().append(
                header::SET_COOKIE,
                checkpoint_cookie(
                    if oidc.is_some() {
                        OIDC_CHECKPOINT
                    } else {
                        CHECKPOINT
                    },
                    "",
                    0,
                ),
            );
            response
        }
        Ok(None) => {
            if let Some(oidc) = oidc {
                return if let Some(name) =
                    external_registration_name(&state, realm.id, key, oidc).await
                {
                    oidc_form(&state, &headers, StatusCode::BAD_REQUEST, &name)
                } else {
                    invalid_link()
                };
            }
            if key_exists(&state, &realm, key).await {
                password_form(
                    &state,
                    &headers,
                    StatusCode::BAD_REQUEST,
                    directory.is_some(),
                    "",
                )
            } else {
                invalid_link()
            }
        }
        Err(error) => {
            eprintln!(
                "Native registration failed for organization {}: {error}",
                realm.id
            );
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
    }
}

enum DirectorySignup {
    Unmanaged,
    Authenticated(browser_ldap::Identity),
    Invalid,
    RateLimited(f64),
}

async fn signup_address(
    state: &UserReads,
    realm: &Realm<'_>,
    key: &str,
) -> Result<Option<(String, bool, bool)>, Box<dyn std::error::Error + Send + Sync>> {
    let db = state.database.client().await?;
    let Some((row, _)) = password_signup(&*db, realm, key, false).await? else {
        return Ok(None);
    };
    let email: String = row.try_get("email")?;
    let managed = match state.ldap_directory.as_ref() {
        Some(directory) => directory.manages_password(&*db, realm.id, &email).await?,
        None => false,
    };
    let direct = row.try_get::<_, Option<i32>>("referred_by_id")?.is_some();
    Ok(Some((email, managed, direct)))
}

async fn check_directory_signup(
    state: &UserReads,
    realm: &Realm<'_>,
    key: &str,
    form: &Form,
) -> Result<DirectorySignup, Box<dyn std::error::Error + Send + Sync>> {
    let Some(directory) = state.ldap_directory.as_ref() else {
        return Ok(DirectorySignup::Unmanaged);
    };
    let Some((email, managed, _)) = signup_address(state, realm, key).await? else {
        return Ok(DirectorySignup::Invalid);
    };
    if !managed {
        return Ok(DirectorySignup::Unmanaged);
    }
    let Some(password) = form
        .post_value("password")
        .filter(|password| !password.is_empty() && password.len() <= 4096)
    else {
        return Ok(DirectorySignup::Invalid);
    };
    let policy = state
        .password_api_key_policy
        .as_ref()
        .ok_or("signup requires a password policy")?;
    let limiter = state
        .rate_limiter
        .as_ref()
        .ok_or("signup requires authentication rate limits")?;
    let quota_email = email.to_ascii_lowercase();
    let rate = limiter
        .check_password_authentication(&quota_email, policy.rules())
        .await?;
    if let Some(seconds) = rate.retry_after {
        return Ok(DirectorySignup::RateLimited(seconds));
    }
    let Some(identity) = directory.authenticate(&email, password).await? else {
        return Ok(DirectorySignup::Invalid);
    };
    limiter.clear_password_authentication(&quota_email).await?;
    Ok(DirectorySignup::Authenticated(identity))
}

async fn finish_signup(
    state: &UserReads,
    organization: &Realm<'_>,
    key: &str,
    form: &Form,
    directory: Option<&browser_ldap::Identity>,
    oidc: Option<&OidcSignupPolicy>,
) -> Result<Option<[HeaderValue; 2]>, Box<dyn std::error::Error + Send + Sync>> {
    let config = state
        .scheduled_writes
        .as_ref()
        .ok_or("signup requires messaging")?;
    let policy = state
        .user_create_policy
        .as_ref()
        .ok_or("signup requires account creation")?;
    let sessions = state
        .sessions
        .as_ref()
        .ok_or("signup requires browser sessions")?;
    let activity = state
        .activity
        .as_ref()
        .ok_or("signup requires the mail queue")?;
    let realm = organization.id;
    let mut db = state.database.writer().await?;
    let tx = db.transaction().await?;
    // Take the organization lock before the confirmation and invitation locks,
    // as in authenticated invitation writes.
    let methods = if oidc.is_some() {
        "TRUE"
    } else {
        method_available(root_directory_configured(state))
    };
    let Some(authentication) = tx
        .query_opt(
            &format!(
                "SELECT {EMAIL_AUTH} AS email, {LDAP_AUTH} AS ldap
             FROM zulip.zerver_realm r WHERE r.id=$1 AND {VALID_REALM} AND {methods}
               AND (r.default_avatar_source='G' OR $2) AND (NOT r.send_welcome_emails OR $3)
             FOR NO KEY UPDATE OF r"
            ),
            &[
                &realm,
                &policy.supports_generated_avatars(),
                &policy.supports_welcome_delivery(),
            ],
        )
        .await?
    else {
        return Ok(None);
    };
    let signup_row = if let Some(oidc) = oidc {
        if oidc.realm != realm {
            return Ok(None);
        }
        tx.query_opt(
            &format!("{OIDC_SIGNUP} FOR UPDATE OF c,p"),
            &[&realm, &key, &oidc.method, &oidc.linked, &oidc.auth_method],
        )
        .await?
        .map(|row| (row, None))
    } else {
        password_signup(&tx, organization, key, true).await?
    };
    let Some((row, import_registration)) = signup_row else {
        return Ok(None);
    };
    if oidc.is_some() && !external_invitation_valid(&tx, realm, &row).await? {
        return Ok(None);
    }
    let signup = row.get("id");
    let email: &str = row.get("email");
    let referrer: Option<i32> = row.try_get("referred_by_id")?;
    let Some(role) = AccountRole::from_id(row.try_get("invited_as")?) else {
        return Ok(None);
    };
    let input = match directory {
        None if oidc.is_some() => {
            let name: &str = row.try_get("verified_name")?;
            let name = if name.is_empty() {
                form.post_value("full_name")
            } else {
                Some(name)
            };
            name.and_then(|name| Identity::from_directory(email, name))
        }
        Some(directory)
            if directory.email.eq_ignore_ascii_case(email)
                && authentication.try_get::<_, bool>("ldap")? =>
        {
            let name = if directory_name_configured(state) {
                directory.full_name.as_deref()
            } else {
                form.post_value("full_name")
            };
            name.and_then(|name| Identity::from_directory(email, name))
        }
        None if authentication.try_get::<_, bool>("email")? => policy.signup_input(form, email),
        _ => return Ok(None),
    };
    let Some(input) = input else {
        return Ok(None);
    };
    if referrer.is_some() {
        invitation_write::clear_reminders(&tx, email).await?;
    }
    let Some(prepared) = user_create::prepare_signup(
        tx,
        realm,
        user_create::AccountOptions {
            role,
            restricted_profile: None,
            skip_default_channels: !row
                .try_get::<_, bool>("include_realm_default_subscriptions")?,
            signup_id: Some(signup),
            signup_referrer: referrer,
        },
        &input,
        config,
        policy,
    )
    .await?
    else {
        return Ok(None);
    };
    let user_create::StagedCreation {
        account,
        transaction: tx,
        mut notices,
        ..
    } = prepared
        .prepare_creation(policy, config)
        .await?
        .stage(config)
        .await?;
    let id = account.id;
    if let Some(directory_id) = directory.and_then(|identity| identity.directory_id.as_ref())
        && !browser_ldap::insert_link(&tx, realm, id, directory_id).await?
    {
        return Ok(None);
    }
    if let Some(oidc) = oidc
        && let Some(subject) = row.try_get::<_, Option<&str>>("external_auth_id")?
        && tx.execute(
            "INSERT INTO zulip.zerver_externalauthid (date_created,external_auth_method_name,external_auth_id,realm_id,user_id)
             VALUES (clock_timestamp(),$1,$2,$3,$4) ON CONFLICT DO NOTHING",
            &[&oidc.method,&subject,&realm,&id],
        ).await? != 1
    {
        return Ok(None);
    }
    let (tx, mut inviter_notice) = match referrer {
        Some(referrer) if row.try_get::<_, bool>("notify_referrer_on_join")? => {
            stage_inviter_notice(
                tx,
                config,
                &state.locales,
                realm,
                referrer,
                id,
                &input.full_name,
            )
            .await?
        }
        _ => (tx, None),
    };
    let profile = tx.query_one(
        "UPDATE zulip.zerver_userprofile SET last_login=clock_timestamp() WHERE id=$1 RETURNING password",
        &[&id],
    ).await?;
    let password: &str = profile.try_get("password")?;
    let backend = if oidc.is_some() {
        EXTERNAL_BACKEND
    } else if directory.is_some() {
        browser_ldap::BACKEND
    } else {
        EMAIL_BACKEND
    };
    let Some(session) = sessions
        .new_authenticated_session(&tx, id, password, backend, DEFAULT_SESSION_AGE, None)
        .await?
    else {
        return Err("could not create registration session".into());
    };
    tx.execute(
        "UPDATE zulip.zerver_preregistrationuser SET status=1, created_user_id=$1 WHERE id=$2",
        &[&id, &signup],
    )
    .await?;
    tx.execute(
        "UPDATE zulip.zerver_preregistrationuser SET status=2 WHERE realm_id=$1 AND id<>$2
          AND upper(email::text)=upper($3::text) AND status=0",
        &[&realm, &signup, &email],
    )
    .await?;
    if let Some(registration) = import_registration {
        let updated = tx
            .execute(
                "UPDATE zulip.zerver_preregistrationrealm
             SET status=1, created_user_id=$1,
               data_import_metadata=data_import_metadata ||
                 '{\"need_select_realm_owner\":false,\"user_activation_url\":null}'::jsonb
             WHERE id=$2 AND created_realm_id=$3 AND status=0",
                &[&id, &registration, &realm],
            )
            .await?;
        if updated != 1 {
            return Ok(None);
        }
    }
    let invite_queues = if let Some(referrer) = referrer {
        let audience = invitation_write::audience(&tx, realm, referrer).await?;
        Some(
            activity
                .notification_queues(realm, &audience)
                .await
                .ok_or("no invitation queues")?,
        )
    } else {
        None
    };
    let cache = config
        .send_cache
        .as_ref()
        .ok_or("signup requires message caching")?;
    let notice_queues = if let Some(notice) = inviter_notice.as_mut() {
        let queues = activity
            .notification_queues(realm, &notice.recipients)
            .await
            .ok_or("no inviter notification queues")?;
        notice.warm(cache).await;
        Some(queues)
    } else {
        None
    };
    let queues = notices
        .queues(activity, realm)
        .await
        .ok_or("no signup event queues")?;
    notices.warm(cache).await;
    tx.commit().await?;
    let cookies = session.cache_after_commit().await;
    if let Err(error) = notices.publish(activity, queues).await {
        eprintln!("Could not publish native signup notifications for user {id}: {error}");
    }
    if let Some(queues) = invite_queues
        && let Err(error) = activity
            .notify_queues(queues, json!({"type": "invites_changed"}))
            .await
    {
        eprintln!("Could not publish native invitation update for organization {realm}: {error}");
    }
    if let Some((notice, queues)) = inviter_notice.zip(notice_queues)
        && let Err(error) = notice.publish(activity, queues).await
    {
        eprintln!(
            "Could not publish native invitation acceptance for organization {realm}: {error}"
        );
    }

    Ok(Some(cookies))
}

async fn stage_inviter_notice<'tx>(
    tx: tokio_postgres::Transaction<'tx>,
    config: &crate::http::ScheduledWriteConfig,
    locales: &Locales,
    realm: i32,
    referrer: i32,
    account: i32,
    name: &str,
) -> Result<
    (tokio_postgres::Transaction<'tx>, Option<DirectNotice>),
    Box<dyn std::error::Error + Send + Sync>,
> {
    let Some(actor) = tx.query_opt(
        "SELECT is_active, default_language FROM zulip.zerver_userprofile WHERE id=$1 AND realm_id=$2",
        &[&referrer, &realm],
    ).await? else {
        return Ok((tx, None));
    };
    if !actor.try_get::<_, bool>("is_active")? {
        return Ok((tx, None));
    }
    let language: &str = actor.try_get("default_language")?;
    let sender = tx
        .query_one(
            "SELECT bot.id, Internal.id FROM zulip.zerver_userprofile bot
         JOIN zulip.zerver_client Internal ON Internal.name='Internal'
         WHERE bot.email='notification-bot@zulip.com' AND bot.is_bot AND bot.is_active",
            &[],
        )
        .await?;
    let bot = sender.try_get(0)?;
    let client = sender.try_get(1)?;
    let origin = config
        .realm_urls
        .get(&realm)
        .ok_or("no invitation origin")?;
    let original = "{user} accepted your invitation to join Zulip!";
    let template = locales.translated(language, original).unwrap_or(original);
    let content = template.replace("{user}", &format!("@_**{name}|{account}**"));
    let rendered = prepare_send_body(
        &tx,
        config,
        realm,
        bot,
        &content,
        origin,
        AttachmentUse::Disabled,
    )
    .await?
    .ok_or("could not render invitation notice")?;
    let input = Input::internal_direct(content, referrer);
    let direct = input
        .prepare_direct(
            tx,
            config,
            bot,
            realm,
            &[referrer],
            DirectMode::ProfileNotice(rendered.body),
        )
        .await?
        .ok_or("could not stage invitation notice")?;
    let cache = config
        .send_cache
        .as_ref()
        .ok_or("invitation notices require message caching")?;
    let (tx, notice) = direct.stage_notice(&input, client, cache).await?;
    Ok((tx, Some(notice)))
}

fn password_form(
    state: &UserReads,
    headers: &HeaderMap,
    status: StatusCode,
    directory_login: bool,
    links: &str,
) -> Response {
    let Some(sessions) = &state.sessions else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let (token, cookie) = csrf_for_page(sessions, headers);
    let directory_name = directory_login && directory_name_configured(state);
    let error = match status {
        StatusCode::TOO_MANY_REQUESTS => {
            r#"<p role="alert">Too many attempts. Try again later.</p>"#
        }
        StatusCode::BAD_REQUEST if directory_name => {
            r#"<p role="alert">Check your directory password. Your directory must provide a valid profile name.</p>"#
        }
        StatusCode::BAD_REQUEST if directory_login => {
            r#"<p role="alert">Enter a valid name and password. If your email is managed by LDAP, use your directory password.</p>"#
        }
        StatusCode::BAD_REQUEST => {
            r#"<p role="alert">Enter a valid name and a password that is hard to guess.</p>"#
        }
        _ => "",
    };
    let (label, minimum, maximum, autocomplete) = if directory_login {
        ("Directory password", 1, 4096, "current-password")
    } else {
        ("Password", 8, 100, "new-password")
    };
    let name_input = if directory_name {
        ""
    } else {
        r#"<label>Full name <input name="full_name" autocomplete="name" maxlength="100" required></label>"#
    };
    native_page(
        status,
        "Finish creating your account",
        &format!(
            r#"{error}<form method="post" action="{FINISH}">
                <input type="hidden" name="csrfmiddlewaretoken" value="{token}">
                {name_input}
                <label>{label} <input type="password" name="password" autocomplete="{autocomplete}" minlength="{minimum}" maxlength="{maximum}" required></label>
                <button type="submit">Create account</button>
            </form>{links}"#
        ),
        cookie,
    )
}

fn oidc_form(
    state: &UserReads,
    headers: &HeaderMap,
    status: StatusCode,
    verified_name: &str,
) -> Response {
    let Some(sessions) = &state.sessions else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let (token, cookie) = csrf_for_page(sessions, headers);
    let error = match status {
        StatusCode::BAD_REQUEST if verified_name.is_empty() => {
            r#"<p role="alert">Enter a valid name to create your account.</p>"#
        }
        StatusCode::BAD_REQUEST => {
            r#"<p role="alert">The account could not be created with this name.</p>"#
        }
        _ => "",
    };
    let name = if verified_name.is_empty() {
        r#"<label>Full name <input name="full_name" autocomplete="name" maxlength="100" required></label>"#.to_owned()
    } else {
        format!(
            "<p>Full name: {}</p>",
            crate::http::website_preview_metadata::escaped_text(verified_name)
        )
    };
    native_page(
        status,
        "Finish creating your account",
        &format!(
            r#"{error}<form method="post" action="{FINISH}">
            <input type="hidden" name="csrfmiddlewaretoken" value="{token}">
            {name}
            <button type="submit">Create account</button>
        </form>"#
        ),
        cookie,
    )
}

async fn external_registration_name(
    state: &UserReads,
    realm: i32,
    key: &str,
    oidc: &OidcSignupPolicy,
) -> Option<String> {
    if oidc.realm != realm {
        return None;
    }
    let db = state.database.client().await.ok()?;
    let row = db
        .query_opt(
            OIDC_SIGNUP,
            &[&realm, &key, &oidc.method, &oidc.linked, &oidc.auth_method],
        )
        .await
        .ok()??;
    if !external_invitation_valid(&*db, realm, &row).await.ok()? {
        return None;
    }
    row.try_get("verified_name").ok()
}

async fn external_invitation_valid(
    db: &impl tokio_postgres::GenericClient,
    realm: i32,
    signup: &tokio_postgres::Row,
) -> Result<bool, tokio_postgres::Error> {
    let inviter: Option<i32> = signup.try_get("referred_by_id")?;
    let invite = if let Some(id) = signup.try_get::<_, Option<i64>>("multiuse_invite_id")? {
        db.query_opt(REUSABLE_INVITE, &[&realm, &None::<&str>, &id])
            .await?
    } else if inviter.is_some() {
        let id: i64 = signup.try_get("id")?;
        let email: &str = signup.try_get("email")?;
        let Some(link) = db.query_opt(
            "SELECT invitation_id FROM zulip.native_external_signup_invitation WHERE signup_id=$1",
            &[&id],
        ).await? else {
            return Ok(false);
        };
        let linked: i64 = link.try_get(0)?;
        let Some(invite) = db
            .query_opt(EMAIL_INVITATION, &[&realm, &email, &linked])
            .await?
        else {
            return Ok(false);
        };
        if !invite.try_get::<_, bool>("supported")?
            || invite.try_get::<_, Option<i32>>("referred_by_id")? != inviter
            || invite.try_get::<_, bool>("notify_referrer_on_join")?
                != signup.try_get::<_, bool>("notify_referrer_on_join")?
        {
            return Ok(false);
        }
        Some(invite)
    } else {
        return Ok(true);
    };
    let Some(invite) = invite else {
        return Ok(false);
    };
    Ok(
        signup.try_get::<_, i16>("invited_as")? == invite.try_get::<_, i16>("invited_as")?
            && signup.try_get::<_, bool>("include_realm_default_subscriptions")?
                == invite.try_get::<_, bool>("include_realm_default_subscriptions")?,
    )
}

fn invalid_link() -> Response {
    native_page(
        StatusCode::BAD_REQUEST,
        "Signup link unavailable",
        r#"<p>This link is invalid, expired, or has already been used.</p>
           <p><a href="/login/">Return to sign in</a></p>"#,
        None,
    )
}

pub(in crate::http) fn valid_key(key: &str) -> bool {
    key.len() == 24
        && key
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'2'..=b'7'))
}

async fn password_signup(
    db: &impl GenericClient,
    realm: &Realm<'_>,
    key: &str,
    lock: bool,
) -> Result<Option<(Row, Option<i64>)>, tokio_postgres::Error> {
    let signup = if lock {
        &format!("{SIGNUP} FOR UPDATE OF c,p")
    } else {
        SIGNUP
    };
    if !realm.import_owner_only
        && let Some(row) = db.query_opt(signup, &[&realm.id, &key]).await?
    {
        return Ok(Some((row, None)));
    }
    // Existing native installations can still register users before they opt in
    // to the additional privileges for completing organization imports.
    let can_complete_import: bool = db.query_one(
        "SELECT has_column_privilege('zulip.zerver_preregistrationrealm','data_import_metadata','SELECT')
            AND has_column_privilege('zulip.zerver_preregistrationrealm','status','UPDATE')",
        &[],
    ).await?.try_get(0)?;
    if !can_complete_import {
        return Ok(None);
    }
    let signup = if lock {
        &format!("{IMPORTED_OWNER_SIGNUP} FOR UPDATE OF c,p,registration")
    } else {
        IMPORTED_OWNER_SIGNUP
    };
    let activation_url = format!("{}{ACCEPT}{key}", realm.origin);
    let Some(row) = db
        .query_opt(signup, &[&realm.id, &key, &activation_url])
        .await?
    else {
        return Ok(None);
    };
    let registration = row.try_get("registration_id")?;
    Ok(Some((row, Some(registration))))
}

async fn key_exists(state: &UserReads, realm: &Realm<'_>, key: &str) -> bool {
    let Ok(db) = state.database.client().await else {
        return false;
    };
    password_signup(&*db, realm, key, false)
        .await
        .is_ok_and(|row| row.is_some())
}

async fn parse_form(state: &UserReads, request: Request) -> Result<(HeaderMap, Form), StatusCode> {
    let sessions = state
        .sessions
        .as_ref()
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let (parts, body) = request.into_parts();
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
            sessions.unique_csrf_cookie(&parts.headers),
            form.post_value("csrfmiddlewaretoken"),
        )
        .map_err(|_| StatusCode::FORBIDDEN)?;
    Ok((parts.headers, form))
}
