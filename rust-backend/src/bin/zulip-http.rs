use std::{
    env,
    error::Error,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
};

use _zulip_backend::http::{
    ActivityConfig, ClientIpSource, DraftWriteConfig, RateLimitConfig, ScheduledEmoji,
    ScheduledWriteConfig, SessionConfig, UserReadConfig, WebPostScheme,
    own_profile::ProfileReadRehearsal, router, router_with_signup_policy,
};
use axum::Router;
use tokio::net::TcpListener;

struct NavigationViewWrites {
    posts: bool,
    details: bool,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let address: SocketAddr = env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:9997".to_owned())
        .parse()?;
    if !address.ip().is_loopback() {
        return Err("zulip-http must listen on a loopback address".into());
    }
    let locale_dir =
        env::var_os("ZULIP_LOCALE_DIR").map_or_else(|| PathBuf::from("locale"), PathBuf::from);
    let cache_manifest = env::var_os("ZULIP_RUST_ALERT_WORD_CACHE_MANIFEST").map(PathBuf::from);
    let lowercase_file = env::var_os("ZULIP_RUST_ALERT_WORD_LOWERCASE_FILE").map(PathBuf::from);
    let alert_word_posts = enabled("ZULIP_RUST_ALERT_WORD_POSTS")?;
    if enabled("ZULIP_RUST_SCHEDULED_CHANNEL_WRITES")?
        && !enabled("ZULIP_RUST_SCHEDULED_DIRECT_WRITES")?
    {
        return Err("Scheduled channel writes require ZULIP_RUST_SCHEDULED_DIRECT_WRITES".into());
    }
    let draft_deletes = enabled("ZULIP_RUST_DRAFT_DELETES")?;
    let navigation_view_writes = NavigationViewWrites {
        posts: enabled("ZULIP_RUST_NAVIGATION_VIEW_POSTS")?,
        details: enabled("ZULIP_RUST_NAVIGATION_VIEW_DETAILS")?,
    };
    let subdomain_policy = env::var_os("ZULIP_RUST_REALM_SUBDOMAIN_POLICY").map(PathBuf::from);
    let public_settings_policy =
        env::var_os("ZULIP_RUST_PUBLIC_SETTINGS_POLICY").map(PathBuf::from);
    let anonymous_home = optional_env("ZULIP_RUST_ANONYMOUS_HOME_REALM")?;
    if anonymous_home.is_some() && public_settings_policy.is_none() {
        return Err("Anonymous home requires ZULIP_RUST_PUBLIC_SETTINGS_POLICY".into());
    }
    let social_auth_start = optional_env("ZULIP_RUST_SOCIAL_AUTH_START_REALM")?;
    let social_auth_languages = optional_env("ZULIP_RUST_SOCIAL_AUTH_START_LANGUAGES")?;
    if social_auth_languages.is_some() && social_auth_start.is_none() {
        return Err("Social authentication languages require a social authentication realm".into());
    }
    if social_auth_start.is_some() && public_settings_policy.is_none() {
        return Err(
            "Social authentication redirects require ZULIP_RUST_PUBLIC_SETTINGS_POLICY".into(),
        );
    }
    let dev_user_list = env::var_os("ZULIP_RUST_DEV_USER_LIST_CONFIG");
    let remote_push_registration = env::var_os("ZULIP_RUST_REMOTE_PUSH_REGISTRATION_CONFIG");
    let logout_host = optional_env("ZULIP_RUST_LOGOUT_HOST")?;
    let logout_languages = optional_env("ZULIP_RUST_LOGOUT_LANGUAGES")?;
    if logout_languages.is_some() && logout_host.is_none() {
        return Err("Logout languages require a canonical logout host".into());
    }
    let browser_redirect_origin = optional_env("ZULIP_RUST_BROWSER_REDIRECT_ORIGIN_WITHOUT_2FA")?;
    let desktop_login_path = optional_env("ZULIP_RUST_ANONYMOUS_DESKTOP_LOGIN_PATH")?;
    let browser_redirect_languages = optional_env("ZULIP_RUST_BROWSER_REDIRECT_LANGUAGES")?;
    let deactivation_login_path = optional_env("ZULIP_RUST_DEACTIVATION_NOTICE_LOGIN_PATH")?;
    if browser_redirect_languages.is_some() && browser_redirect_origin.is_none() {
        return Err("Browser redirect languages require a browser redirect origin".into());
    }
    if desktop_login_path.is_some() && browser_redirect_origin.is_none() {
        return Err("Anonymous desktop redirects require the browser redirect origin".into());
    }
    if deactivation_login_path.is_some() && browser_redirect_origin.is_none() {
        return Err("Deactivation notice redirects require the browser redirect origin".into());
    }
    let scim_reads_policy = env::var_os("ZULIP_RUST_SCIM_READS_POLICY");
    let native_scim_reads = enabled("ZULIP_RUST_NATIVE_SCIM_READS")?;
    let scim_group_create = enabled("ZULIP_RUST_SCIM_GROUP_CREATE")?;
    let scim_group_rename = enabled("ZULIP_RUST_SCIM_GROUP_RENAME")?;
    let scim_group_membership = enabled("ZULIP_RUST_SCIM_GROUP_MEMBERSHIP")?;
    let scim_group_writes = scim_group_create || scim_group_rename || scim_group_membership;
    let scim_user_create_config = env::var_os("ZULIP_RUST_SCIM_USER_CREATE_CONFIG");
    let scim_user_name_cache = env::var_os("ZULIP_RUST_SCIM_USER_NAME_CACHE_MANIFEST");
    let scim_custom_fields = enabled("ZULIP_RUST_SCIM_CUSTOM_PROFILE_FIELD_WRITES")?;
    let scim_user_role_cache = env::var_os("ZULIP_RUST_SCIM_USER_ROLE_CACHE_MANIFEST");
    let scim_user_email_cache = env::var_os("ZULIP_RUST_SCIM_USER_EMAIL_CACHE_MANIFEST");
    let scim_disposable_domains =
        env::var_os("ZULIP_RUST_SCIM_DISPOSABLE_EMAIL_DOMAINS").or_else(|| {
            if native_scim_reads
                && (scim_user_create_config.is_some() || scim_user_email_cache.is_some())
            {
                env::var_os("ZULIP_RUST_NATIVE_SIGNUP_DISPOSABLE_DOMAINS")
            } else {
                None
            }
        });
    let scim_user_reactivation_cache =
        env::var_os("ZULIP_RUST_SCIM_USER_REACTIVATION_CACHE_MANIFEST");
    let scim_user_deactivation_cache =
        env::var_os("ZULIP_RUST_SCIM_USER_DEACTIVATION_CACHE_MANIFEST");
    let scim_writes = scim_group_writes
        || scim_user_create_config.is_some()
        || scim_user_name_cache.is_some()
        || scim_custom_fields
        || scim_user_role_cache.is_some()
        || scim_user_email_cache.is_some()
        || scim_user_reactivation_cache.is_some()
        || scim_user_deactivation_cache.is_some();
    if native_scim_reads && scim_reads_policy.is_none() {
        return Err("Native SCIM requires an organization policy".into());
    }
    if scim_writes && scim_reads_policy.is_none() {
        return Err("SCIM writes require ZULIP_RUST_SCIM_READS_POLICY".into());
    }
    if scim_disposable_domains.is_some()
        && scim_user_email_cache.is_none()
        && scim_user_create_config.is_none()
    {
        return Err(
            "SCIM disposable email domains require staged user creation or email updates".into(),
        );
    }
    let public_pages = env::var_os("ZULIP_RUST_PUBLIC_PAGES_SNAPSHOT");
    let realm_import_status = env::var_os("ZULIP_RUST_REALM_IMPORT_STATUS_POLICY");
    let realm_selector = env::var_os("ZULIP_RUST_REALM_SELECTOR_CONFIG");
    let browser_login_policy = env::var_os("ZULIP_RUST_BROWSER_LOGIN_POLICY");
    let native_browser_origin = optional_env("ZULIP_RUST_NATIVE_BROWSER_ORIGIN")?;
    if native_browser_origin.is_some() && browser_login_policy.is_some() {
        return Err("Configure only one browser login mode".into());
    }
    let browser_jwt_policy = env::var_os("ZULIP_RUST_BROWSER_JWT_POLICY");
    let browser_handoff_policy = env::var_os("ZULIP_RUST_BROWSER_HANDOFF_POLICY");
    let browser_oidc_policy = env::var_os("ZULIP_RUST_BROWSER_OIDC_POLICY");
    let browser_saml_policy = env::var_os("ZULIP_RUST_BROWSER_SAML_POLICY");
    let browser_github_policy = env::var_os("ZULIP_RUST_BROWSER_GITHUB_POLICY");
    let browser_gitlab_policy = env::var_os("ZULIP_RUST_BROWSER_GITLAB_POLICY");
    let browser_google_policy = env::var_os("ZULIP_RUST_BROWSER_GOOGLE_POLICY");
    let app = match env::var("ZULIP_RUST_DATABASE_URL") {
        Ok(database) => {
            let app = user_read_router(
                &locale_dir,
                &database,
                cache_manifest.as_deref(),
                lowercase_file.as_deref(),
                alert_word_posts,
                draft_deletes,
                navigation_view_writes,
            )
            .await?;
            let app = if let Some(config) = realm_selector {
                app.merge(
                    _zulip_backend::http::realm_selector::router(&database, Path::new(&config))
                        .await?,
                )
            } else {
                app
            };
            let app = if let Some(host) = logout_host {
                app.merge(logout_router(&database, &host, logout_languages.as_deref()).await?)
            } else {
                app
            };
            let browser_redirects = if let Some(origin) = browser_redirect_origin {
                Some(
                    browser_redirect_router(
                        &database,
                        &origin,
                        desktop_login_path.as_deref(),
                        browser_redirect_languages.as_deref(),
                        deactivation_login_path.as_deref(),
                    )
                    .await?,
                )
            } else {
                None
            };
            let app = match (public_pages, browser_redirects) {
                (Some(snapshot), browser_redirects) => {
                    #[cfg(not(unix))]
                    return Err("Public page snapshots require Unix file permissions".into());
                    #[cfg(unix)]
                    app.merge(
                        _zulip_backend::http::public_pages::router_with_browser_redirects(
                            Path::new(&snapshot),
                            &database,
                            browser_redirects,
                        )
                        .await?,
                    )
                }
                (None, Some(browser)) => app.merge(browser),
                (None, None) => app,
            };
            let app = if let Some(path) = realm_import_status {
                app.merge(
                    _zulip_backend::http::realm_import_status::router(
                        Path::new(&path),
                        &locale_dir,
                        &database,
                    )
                    .await?,
                )
            } else {
                app
            };
            let app = if let Some(path) = browser_login_policy {
                app.merge(browser_login_router(&database, Path::new(&path)).await?)
            } else {
                app
            };
            let app = if let Some(origin) = native_browser_origin.as_deref() {
                app.merge(
                    native_browser_login_router(
                        &database,
                        origin,
                        browser_jwt_policy.is_some()
                            || browser_handoff_policy.is_some()
                            || browser_oidc_policy.is_some()
                            || browser_saml_policy.is_some()
                            || browser_github_policy.is_some()
                            || browser_gitlab_policy.is_some()
                            || browser_google_policy.is_some(),
                        (
                            browser_oidc_policy.as_deref().map(Path::new),
                            browser_saml_policy.as_deref().map(Path::new),
                        ),
                        browser_github_policy.is_some(),
                        browser_gitlab_policy.is_some(),
                        browser_google_policy.is_some(),
                    )
                    .await?,
                )
            } else {
                app
            };
            let app = if let Some(path) = browser_jwt_policy {
                app.merge(
                    browser_external_auth_router(
                        &database,
                        Path::new(&path),
                        BrowserExternalAuth::Jwt,
                        native_browser_origin.as_deref(),
                    )
                    .await?,
                )
            } else {
                app
            };
            let app = if let Some(path) = browser_handoff_policy {
                app.merge(
                    browser_external_auth_router(
                        &database,
                        Path::new(&path),
                        BrowserExternalAuth::Handoff,
                        native_browser_origin.as_deref(),
                    )
                    .await?,
                )
            } else {
                app
            };
            let app = if let Some(path) = browser_saml_policy {
                app.merge(
                    browser_external_auth_router(
                        &database,
                        Path::new(&path),
                        BrowserExternalAuth::Saml,
                        native_browser_origin.as_deref(),
                    )
                    .await?,
                )
            } else {
                app
            };
            let app = if let Some(path) = browser_oidc_policy {
                app.merge(
                    browser_external_auth_router(
                        &database,
                        Path::new(&path),
                        BrowserExternalAuth::Oidc,
                        native_browser_origin.as_deref(),
                    )
                    .await?,
                )
            } else {
                app
            };
            let app = if let Some(path) = browser_github_policy {
                app.merge(
                    browser_external_auth_router(
                        &database,
                        Path::new(&path),
                        BrowserExternalAuth::Github,
                        native_browser_origin.as_deref(),
                    )
                    .await?,
                )
            } else {
                app
            };
            let app = if let Some(path) = browser_gitlab_policy {
                app.merge(
                    browser_external_auth_router(
                        &database,
                        Path::new(&path),
                        BrowserExternalAuth::Gitlab,
                        native_browser_origin.as_deref(),
                    )
                    .await?,
                )
            } else {
                app
            };
            let app = if let Some(path) = browser_google_policy {
                app.merge(
                    browser_external_auth_router(
                        &database,
                        Path::new(&path),
                        BrowserExternalAuth::Google,
                        native_browser_origin.as_deref(),
                    )
                    .await?,
                )
            } else {
                app
            };
            let app = if let Some(path) = scim_reads_policy {
                #[cfg(unix)]
                {
                    let path = Path::new(&path);
                    let scim = if scim_writes {
                        scim_write_router(
                            &database,
                            path,
                            _zulip_backend::http::scim_reads::GroupWrites {
                                create: scim_group_create,
                                rename: scim_group_rename,
                                membership: scim_group_membership,
                                require_policy: native_scim_reads && scim_group_writes,
                            },
                            _zulip_backend::http::scim_reads::UserWrites {
                                name_cache: scim_user_name_cache.as_deref().map(Path::new),
                                require_name_policy: native_scim_reads
                                    && scim_user_name_cache.is_some(),
                                role_cache: scim_user_role_cache.as_deref().map(Path::new),
                                profile_messages: scim_profile_messages(
                                    &locale_dir,
                                    scim_custom_fields,
                                    native_scim_reads,
                                )?,
                                email: scim_user_email_cache.as_deref().map(|cache| {
                                    _zulip_backend::http::scim_reads::UserEmailFiles {
                                        cache: Path::new(cache),
                                        disposable_domains: scim_disposable_domains
                                            .as_deref()
                                            .map(Path::new),
                                    }
                                }),
                                require_email_policy: native_scim_reads
                                    && scim_user_email_cache.is_some(),
                                reactivation_cache: scim_user_reactivation_cache
                                    .as_deref()
                                    .map(Path::new),
                                creation: None,
                                deactivation: None,
                            },
                            scim_user_deactivation_cache.as_deref().map(Path::new),
                            scim_user_create_config
                                .as_deref()
                                .map(|path| (Path::new(path), native_scim_reads)),
                            scim_disposable_domains.as_deref().map(Path::new),
                        )
                        .await?
                    } else {
                        _zulip_backend::http::scim_reads::router(&database, path).await?
                    };
                    let scim = if native_scim_reads {
                        _zulip_backend::http::scim_reads::with_native_auth(scim, path)
                    } else {
                        scim
                    };
                    app.merge(scim)
                }
                #[cfg(not(unix))]
                {
                    drop(path);
                    return Err("The SCIM read pilot requires Unix".into());
                }
            } else {
                app
            };
            let app = if let Some(path) = dev_user_list {
                app.merge(
                    _zulip_backend::http::dev_user_list::router(
                        &database,
                        Path::new(&path),
                        &locale_dir,
                    )
                    .await?,
                )
            } else {
                app
            };
            let app = if let Some(path) = remote_push_registration {
                app.merge(
                    _zulip_backend::http::remote_push_registration::router(
                        &database,
                        Path::new(&path),
                        &locale_dir,
                    )
                    .await?,
                )
            } else {
                app
            };
            let app = match subdomain_policy {
                None => app,
                Some(policy) => {
                    #[cfg(unix)]
                    {
                        let pilot = _zulip_backend::http::realm_subdomain_response::pilot_router(
                            &database,
                            &env::var("ZULIP_RUST_REALM_SUBDOMAIN_HOST")?,
                            &policy,
                            &locale_dir,
                        )
                        .await?;
                        app.merge(pilot)
                    }
                    #[cfg(not(unix))]
                    {
                        drop(policy);
                        return Err("Subdomain availability pilot requires Unix".into());
                    }
                }
            };
            match public_settings_policy {
                None => app,
                Some(policy) => {
                    #[cfg(unix)]
                    {
                        let session_file =
                            env::var_os("ZULIP_RUST_DJANGO_SECRET_KEY_FILE").map(PathBuf::from);
                        let backends;
                        let cookie;
                        let csrf;
                        let session = if enabled("ZULIP_RUST_PUBLIC_SETTINGS_SIGNED_SESSIONS")? {
                            backends = env::var("ZULIP_RUST_DJANGO_AUTH_BACKENDS")?;
                            cookie = env::var("ZULIP_RUST_SESSION_COOKIE_NAME")?;
                            csrf = env::var("ZULIP_RUST_CSRF_COOKIE_NAME")?;
                            Some(SessionConfig {
                                secret_file: session_file.as_deref().ok_or(
                                    "Public settings sessions require a Django signing key",
                                )?,
                                backends: &backends,
                                cookie_name: &cookie,
                                csrf_cookie_name: &csrf,
                            })
                        } else {
                            None
                        };
                        let pilot = _zulip_backend::http::public_settings::pilot_router(
                            &database,
                            &policy,
                            &locale_dir,
                            session,
                            anonymous_home
                                .as_deref()
                                .map(|realm| {
                                    env::var("ZULIP_RUST_ANONYMOUS_HOME_LOGIN_PATH")
                                        .map(|path| (realm, path))
                                })
                                .transpose()?,
                        )
                        .await?;
                        let app = app.merge(pilot);
                        if let Some(subdomain) = social_auth_start.as_deref() {
                            app.merge(_zulip_backend::http::social_auth_start::router(
                                &policy,
                                subdomain,
                                social_auth_languages.as_deref(),
                            )?)
                        } else {
                            app
                        }
                    }
                    #[cfg(not(unix))]
                    {
                        drop(policy);
                        return Err("Public server settings pilot requires Unix".into());
                    }
                }
            }
        }
        Err(env::VarError::NotPresent) => {
            if browser_login_policy.is_some()
                || native_browser_origin.is_some()
                || browser_jwt_policy.is_some()
                || browser_handoff_policy.is_some()
                || browser_oidc_policy.is_some()
                || browser_saml_policy.is_some()
                || browser_github_policy.is_some()
                || browser_gitlab_policy.is_some()
                || browser_google_policy.is_some()
            {
                return Err("Browser sign-in requires ZULIP_RUST_DATABASE_URL".into());
            }
            if public_pages.is_some() {
                return Err("Public page snapshots require ZULIP_RUST_DATABASE_URL".into());
            }
            if realm_selector.is_some() {
                return Err("Realm selector requires ZULIP_RUST_DATABASE_URL".into());
            }
            if scim_reads_policy.is_some() {
                return Err("SCIM reads require ZULIP_RUST_DATABASE_URL".into());
            }
            if logout_host.is_some() {
                return Err("Logout requires ZULIP_RUST_DATABASE_URL".into());
            }
            if browser_redirect_origin.is_some() {
                return Err("Browser redirects require ZULIP_RUST_DATABASE_URL".into());
            }
            if remote_push_registration.is_some() {
                return Err("Remote device registration requires ZULIP_RUST_DATABASE_URL".into());
            }
            if dev_user_list.is_some() {
                return Err("Development user listing requires ZULIP_RUST_DATABASE_URL".into());
            }
            if public_settings_policy.is_some() {
                return Err("Public server settings pilot requires ZULIP_RUST_DATABASE_URL".into());
            }
            if subdomain_policy.is_some() {
                return Err("Subdomain availability pilot requires ZULIP_RUST_DATABASE_URL".into());
            }
            if env::var_os("ZULIP_RUST_INVITATION_READ_POLICY").is_some() {
                return Err("Invitation-list pilot requires ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_INVITATION_WRITES")? {
                return Err("Invitation writes require ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_MESSAGE_FLAG_WRITES")? {
                return Err("Message flag writes require ZULIP_RUST_DATABASE_URL".into());
            }
            if env::var_os("ZULIP_RUST_MESSAGE_READ_MOBILE_SHARDS").is_some() {
                return Err("Message read writes require ZULIP_RUST_DATABASE_URL".into());
            }
            if env::var_os("ZULIP_RUST_REALM_ASSET_POLICY").is_some() {
                return Err("Realm asset reads require ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_USER_TOPIC_WRITES")? {
                return Err("User-topic writes require ZULIP_RUST_DATABASE_URL".into());
            }
            if env::var_os("ZULIP_RUST_LOCAL_CHANNEL_ICON_CONFIG").is_some() {
                return Err("Local channel icon pilot requires ZULIP_RUST_DATABASE_URL".into());
            }
            if env::var_os("ZULIP_RUST_USER_DIRECTORY_PILOT_DIR").is_some() {
                return Err("User-directory pilot requires ZULIP_RUST_DATABASE_URL".into());
            }
            if env::var_os("ZULIP_RUST_PEER_EMAIL_PILOT_DIR").is_some() {
                return Err("Peer-email pilot requires ZULIP_RUST_DATABASE_URL".into());
            }
            if env::var_os("ZULIP_RUST_PEER_PROFILE_PILOT_DIR").is_some() {
                return Err("Peer-profile pilot requires ZULIP_RUST_DATABASE_URL".into());
            }
            if env::var_os("ZULIP_RUST_OWN_SUBSCRIPTION_THRESHOLD").is_some() {
                return Err("Own-subscriptions pilot requires ZULIP_RUST_DATABASE_URL".into());
            }
            if env::var_os("ZULIP_RUST_REALM_PRESENCE_CONFIG").is_some() {
                return Err("Realm-presence pilot requires ZULIP_RUST_DATABASE_URL".into());
            }
            if env::var_os("ZULIP_RUST_SINGLE_PRESENCE_CONFIG").is_some() {
                return Err("Single-presence pilot requires ZULIP_RUST_DATABASE_URL".into());
            }
            if env::var_os("ZULIP_RUST_OWN_PROFILE_PILOT_DIR").is_some() {
                return Err("Own-profile pilot requires ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_USER_GROUP_READ_PILOT")? {
                return Err("User-group read pilot requires ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_USER_GROUP_DETAIL_READ_PILOT")? {
                return Err("User-group detail read pilot requires ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_USER_GROUP_MEMBERSHIP_READ_PILOT")? {
                return Err(
                    "User-group membership read pilot requires ZULIP_RUST_DATABASE_URL".into(),
                );
            }
            if enabled("ZULIP_RUST_GROUP_MEMBERSHIP_WRITES")? {
                return Err("User group membership writes require ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_CHANNEL_CREATE_WRITES")? {
                return Err("Channel creation requires ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_GROUP_CREATE_WRITES")? {
                return Err("User group creation requires ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_GROUP_DEACTIVATE_WRITES")? {
                return Err("User group deactivation requires ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_GROUP_SUBGROUPS_WRITES")? {
                return Err("User group subgroup updates requires ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_GROUP_METADATA_WRITES")? {
                return Err("User group metadata writes require ZULIP_RUST_DATABASE_URL".into());
            }
            if env::var_os("ZULIP_RUST_MULTIUSE_INVITE_DEFAULT_MINUTES").is_some() {
                return Err("Multiuse invitation writes require ZULIP_RUST_DATABASE_URL".into());
            }
            if env::var_os("ZULIP_RUST_PUSH_REGISTRATION_MOBILE_SHARDS").is_some() {
                return Err("Push registration writes require ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_LOCAL_PUSH_TOKEN_WRITES")? {
                return Err("Local push token writes require ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_DEVICE_WRITES")? {
                return Err("Device writes require ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_REALM_USER_DEFAULT_WRITES")? {
                return Err("Realm user defaults require ZULIP_RUST_DATABASE_URL".into());
            }
            if env::var_os("ZULIP_RUST_CHANNEL_EMAIL_GATEWAY").is_some() {
                return Err("Channel email addresses require ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_CHANNEL_ID_READ_PILOT")? {
                return Err("Channel ID read pilot requires ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_USER_STATUS_READ_PILOT")? {
                return Err("User status read pilot requires ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_USER_STATUS_WRITES")? {
                return Err("User status writes require ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_MESSAGE_RENDER")? {
                return Err("Message rendering requires ZULIP_RUST_DATABASE_URL".into());
            }
            if env::var_os("ZULIP_RUST_MESSAGE_SEND_CACHE").is_some() {
                return Err("Sending messages requires ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_MESSAGE_FETCH_READ")? {
                return Err("Message fetch requires ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_SELF_HOSTED_BILLING_WITHOUT_BOUNCER")?
                || enabled("ZULIP_RUST_SELF_HOSTED_BILLING_REDIRECT_WITHOUT_2FA")?
            {
                return Err("Self-hosted billing requires ZULIP_RUST_DATABASE_URL".into());
            }
            if env::var_os("ZULIP_RUST_SUMMARY_CONFIG").is_some()
                || env::var_os("ZULIP_RUST_NATIVE_SUMMARY_POLICY").is_some()
            {
                return Err("Message summary requires ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_MESSAGE_NARROW_MATCHES")? {
                return Err("Message narrow matching requires ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_MESSAGE_CONTENT_WRITES")? {
                return Err("Message content writes require ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_MESSAGE_READ_ONE")? {
                return Err("Single message reads require ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_MESSAGE_HISTORY")? {
                return Err("Message history requires ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_BOT_READS")? {
                return Err("Bot reads require ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_CHANNEL_FOLDER_WRITES")? {
                return Err("Channel folder writes require ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_PROFILE_FIELD_WRITES")? {
                return Err("Profile field writes require ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_PROFILE_DATA_WRITES")? {
                return Err("Profile data writes require ZULIP_RUST_DATABASE_URL".into());
            }
            if env::var_os("ZULIP_RUST_TYPING_CHANNEL_LIMIT").is_some() {
                return Err("Typing writes require ZULIP_RUST_DATABASE_URL".into());
            }
            if env::var_os("ZULIP_RUST_REALM_EMOJI_CACHE_MANIFEST").is_some() {
                return Err("Realm emoji writes require ZULIP_RUST_DATABASE_URL".into());
            }
            if env::var_os("ZULIP_RUST_MESSAGE_INTERACTION_CACHE_MANIFEST").is_some() {
                return Err(
                    "Reaction and submessage writes require ZULIP_RUST_DATABASE_URL".into(),
                );
            }
            if enabled("ZULIP_RUST_DEFAULT_CHANNEL_WRITES")? {
                return Err("Default channel writes require ZULIP_RUST_DATABASE_URL".into());
            }
            if env::var_os("ZULIP_RUST_MUTED_USER_CACHE_MANIFEST").is_some() {
                return Err("Muted user writes require ZULIP_RUST_DATABASE_URL".into());
            }
            if env::var_os("ZULIP_RUST_OWN_SUBSCRIPTION_WRITE_LIMIT").is_some() {
                return Err("Own subscription writes require ZULIP_RUST_DATABASE_URL".into());
            }
            if env::var_os("ZULIP_RUST_MESSAGE_DELETE_MOBILE_SHARDS").is_some() {
                return Err("Message deletion requires ZULIP_RUST_DATABASE_URL".into());
            }
            if env::var_os("ZULIP_RUST_API_KEY_CACHE_MANIFEST").is_some() {
                return Err("API key rotation requires ZULIP_RUST_DATABASE_URL".into());
            }
            if env::var_os("ZULIP_RUST_USER_SETTINGS_CACHE_MANIFEST").is_some() {
                return Err("User settings writes require ZULIP_RUST_DATABASE_URL".into());
            }
            if env::var_os("ZULIP_RUST_PRESENCE_WRITE_CONFIG").is_some() {
                return Err("Presence writes require ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_SUBSCRIPTION_STATUS_READ_PILOT")? {
                return Err(
                    "Subscription status read pilot requires ZULIP_RUST_DATABASE_URL".into(),
                );
            }
            if enabled("ZULIP_RUST_SUBSCRIPTION_WRITES")? {
                return Err("Subscription setting writes require ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_SUBSCRIBED_CHANNELS_READ_PILOT")? {
                return Err(
                    "Subscribed channels read pilot requires ZULIP_RUST_DATABASE_URL".into(),
                );
            }
            if enabled("ZULIP_RUST_CHANNEL_MEMBERS_READ_PILOT")? {
                return Err("Channel members read pilot requires ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_CHANNEL_DETAILS_READ_PILOT")? {
                return Err("Channel details read pilot requires ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_CHANNEL_LIST_READ_PILOT")? {
                return Err("Channel list read pilot requires ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_READ_RECEIPTS_READ_PILOT")? {
                return Err("Read receipts read pilot requires ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_EXPORT_CONSENTS_READ_PILOT")? {
                return Err("Export consents read pilot requires ZULIP_RUST_DATABASE_URL".into());
            }
            if optional_env("ZULIP_RUST_LOCAL_EXPORT_ORIGINS")?.is_some() {
                return Err("Realm export reads require ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_REALM_DOMAIN_WRITES")? {
                return Err("Realm domain writes require ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_REALM_PLAYGROUND_WRITES")? {
                return Err("Realm playground writes require ZULIP_RUST_DATABASE_URL".into());
            }
            if env::var_os("ZULIP_RUST_LINKIFIER_CACHE_MANIFEST").is_some() {
                return Err("Realm linkifier writes require ZULIP_RUST_DATABASE_URL".into());
            }
            if env::var_os("ZULIP_RUST_CHANNEL_TOPICS_LOWERCASE_FILE").is_some() {
                return Err("Channel topic reads require ZULIP_RUST_DATABASE_URL".into());
            }
            if optional_env("ZULIP_RUST_EMOJI_URL_BASE")?.is_some() {
                return Err("Custom emoji reads require ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_DRAFT_POSTS")? {
                return Err("Draft POST requires ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_DRAFT_PATCHES")? {
                return Err("Draft PATCH requires ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_DM_PIN_WRITES")? {
                return Err("Direct-message pin writes require ZULIP_RUST_DATABASE_URL".into());
            }
            if draft_deletes {
                return Err("Draft DELETE requires ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_REMINDER_DELETES")? {
                return Err("Reminder DELETE requires ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_SCHEDULED_MESSAGE_DELETES")? {
                return Err("Scheduled message DELETE requires ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_SCHEDULED_DIRECT_WRITES")? {
                return Err("Scheduled DM writes require ZULIP_RUST_DATABASE_URL".into());
            }
            if enabled("ZULIP_RUST_SCHEDULED_MESSAGE_RESCHEDULES")? {
                return Err(
                    "Scheduled message rescheduling requires ZULIP_RUST_DATABASE_URL".into(),
                );
            }
            if enabled("ZULIP_RUST_BOT_STORAGE_DELETES")? {
                return Err("Bot storage DELETE requires ZULIP_RUST_DATABASE_URL".into());
            }
            if navigation_view_writes.posts || navigation_view_writes.details {
                return Err("Navigation view writes require ZULIP_RUST_DATABASE_URL".into());
            }
            if lowercase_file.is_some() || alert_word_posts {
                return Err("Alert-word writes require ZULIP_RUST_DATABASE_URL".into());
            }
            if cache_manifest.is_some() {
                return Err("Alert-word cache readiness requires ZULIP_RUST_DATABASE_URL".into());
            }
            if optional_env("ZULIP_RUST_WEB_POST_SCHEME")?.is_some() {
                return Err("Web writes require ZULIP_RUST_DATABASE_URL".into());
            }
            router(&locale_dir)?
        }
        Err(error) => return Err(error.into()),
    };
    let app = if let Some(origin) = optional_env("ZULIP_RUST_CSP_REPORT_ORIGIN")? {
        app.merge(_zulip_backend::http::csp_report::router(&origin)?)
    } else {
        app
    };
    let app = if let Some(origin) = optional_env("ZULIP_RUST_REGISTRATION_TRANSFER_ORIGIN")? {
        let url = optional_env("ZULIP_RUST_REDIS_URL")?
            .ok_or("Registration transfer verification requires ZULIP_RUST_REDIS_URL")?;
        let prefix = optional_env("ZULIP_RUST_REDIS_KEY_PREFIX")?.unwrap_or_default();
        app.merge(
            _zulip_backend::http::registration_transfer::router(
                &origin,
                &url,
                &prefix,
                &locale_dir,
            )
            .await?,
        )
    } else {
        app
    };
    let app = if let Some(origin) = optional_env("ZULIP_RUST_HEALTH_ORIGIN")? {
        let dsn = env::var("ZULIP_RUST_HEALTH_DATABASE_URL")?;
        let redis_url = env::var("ZULIP_RUST_REDIS_URL")?;
        let broker_url = optional_env("ZULIP_RUST_HEALTH_AMQP_URL")?;
        let memcached_address = env::var("ZULIP_RUST_HEALTH_MEMCACHED_ADDRESS")?.parse()?;
        let cache_prefix = optional_env("ZULIP_RUST_HEALTH_CACHE_PREFIX")?.unwrap_or_default();
        app.merge(_zulip_backend::http::readiness::router(
            &origin,
            &dsn,
            &redis_url,
            broker_url,
            memcached_address,
            cache_prefix,
            &locale_dir,
        )?)
    } else {
        app
    };
    let app = app.merge(_zulip_backend::http::deployment_redirect_router(
        optional_env("ZULIP_RUST_DEPLOYMENT_REDIRECT_ORIGIN")?.as_deref(),
        optional_env("ZULIP_RUST_DEPLOYMENT_REDIRECT_MODE")?.as_deref(),
        optional_env("ZULIP_RUST_DEPLOYMENT_REDIRECT_LANGUAGES")?.as_deref(),
    )?);
    let app = app.merge(_zulip_backend::http::localized_remote_sso_start_router(
        optional_env("ZULIP_RUST_LOCALIZED_REMOTE_SSO_START_ORIGIN")?.as_deref(),
        optional_env("ZULIP_RUST_LOCALIZED_REMOTE_SSO_START_LANGUAGES")?.as_deref(),
    )?);
    let app = app.merge(_zulip_backend::http::root_password_reset::router(
        optional_env("ZULIP_RUST_ROOT_PASSWORD_RESET_ORIGINS")?.as_deref(),
        optional_env("ZULIP_RUST_ROOT_PASSWORD_RESET_LANGUAGES")?.as_deref(),
    )?);
    let listener = TcpListener::bind(address).await?;
    eprintln!("Zulip HTTP listening on {}", listener.local_addr()?);
    let server = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    );
    tokio::select! {
        result = async { server.await } => result?,
        result = native_channel_read_cleanup() => result?,
        result = native_thumbnail_worker() => result?,
    }
    Ok(())
}

async fn native_channel_read_cleanup() -> Result<(), Box<dyn Error>> {
    if env::var_os("ZULIP_RUST_NATIVE_EVENTS_SECRET_FILE").is_some()
        && env::var_os("ZULIP_RUST_OWN_SUBSCRIPTION_WRITE_LIMIT").is_some()
    {
        let database = env::var("ZULIP_RUST_DATABASE_URL")?;
        let broker = env::var("ZULIP_RUST_AMQP_URL")?;
        let shards = optional_env("ZULIP_RUST_USER_ACTIVITY_SHARDS")?
            .map_or(Ok(1), |value| value.parse())?;
        let routing_file = env::var_os("ZULIP_RUST_TORNADO_ROUTING_FILE").map(PathBuf::from);
        let mobile_shards = optional_env("ZULIP_RUST_MESSAGE_READ_MOBILE_SHARDS")?
            .map(|value| value.parse())
            .transpose()?;
        _zulip_backend::http::channel_read_cleanup::run(
            &database,
            ActivityConfig {
                url: &broker,
                shards,
                tornado_routing_file: routing_file.as_deref(),
            },
            mobile_shards,
        )
        .await;
    }
    std::future::pending().await
}

struct NativeThumbnailSettings {
    broker: String,
    shards: u32,
    routing_file: Option<PathBuf>,
    config: _zulip_backend::http::attachment_upload::Config,
    send_cache: Option<_zulip_backend::http::MessageSendCache>,
}

fn native_thumbnail_settings() -> Result<Option<NativeThumbnailSettings>, Box<dyn Error>> {
    if !enabled("ZULIP_RUST_NATIVE_THUMBNAIL_WORKER")? {
        return Ok(None);
    }
    if env::var_os("ZULIP_RUST_NATIVE_EVENTS_SECRET_FILE").is_none() {
        return Err("The native thumbnail worker requires native event delivery".into());
    }
    let broker = env::var("ZULIP_RUST_AMQP_URL")?;
    let manifest = env::var_os("ZULIP_RUST_ATTACHMENT_UPLOAD_CONFIG")
        .ok_or("The native thumbnail worker requires ZULIP_RUST_ATTACHMENT_UPLOAD_CONFIG")?;
    let config = _zulip_backend::http::attachment_upload::Config::from_file(Path::new(&manifest))?;
    let shards =
        optional_env("ZULIP_RUST_USER_ACTIVITY_SHARDS")?.map_or(Ok(1), |value| value.parse())?;
    let routing_file = env::var_os("ZULIP_RUST_TORNADO_ROUTING_FILE").map(PathBuf::from);
    let send_cache = optional_env("ZULIP_RUST_MESSAGE_SEND_CACHE")?
        .map(|value| serde_json::from_str::<_zulip_backend::http::MessageSendCache>(&value))
        .transpose()?;
    Ok(Some(NativeThumbnailSettings {
        broker,
        shards,
        routing_file,
        config,
        send_cache,
    }))
}

async fn native_thumbnail_worker() -> Result<(), Box<dyn Error>> {
    let Some(settings) = native_thumbnail_settings()? else {
        return std::future::pending().await;
    };
    let database = env::var("ZULIP_RUST_DATABASE_URL")?;
    _zulip_backend::http::thumbnail_worker::run(
        &database,
        ActivityConfig {
            url: &settings.broker,
            shards: settings.shards,
            tornado_routing_file: settings.routing_file.as_deref(),
        },
        settings.config,
        settings.send_cache,
    )
    .await
}

async fn browser_thumbnail_renderer()
-> Result<Option<_zulip_backend::http::thumbnail_worker::OnDemand>, Box<dyn Error>> {
    let Some(settings) = native_thumbnail_settings()? else {
        return Ok(None);
    };
    Ok(Some(
        _zulip_backend::http::thumbnail_worker::OnDemand::connect(
            ActivityConfig {
                url: &settings.broker,
                shards: settings.shards,
                tornado_routing_file: settings.routing_file.as_deref(),
            },
            settings.config,
            settings.send_cache,
        )
        .await?,
    ))
}

async fn logout_router(
    database: &str,
    host: &str,
    languages: Option<&str>,
) -> Result<Router, Box<dyn Error>> {
    use _zulip_backend::http::logout;

    let secret = PathBuf::from(
        env::var_os("ZULIP_RUST_DJANGO_SECRET_KEY_FILE")
            .ok_or("Logout requires a Django signing key")?,
    );
    let backends = env::var("ZULIP_RUST_DJANGO_AUTH_BACKENDS")?;
    let cookie_name = env::var("ZULIP_RUST_SESSION_COOKIE_NAME")?;
    let csrf_cookie_name = env::var("ZULIP_RUST_CSRF_COOKIE_NAME")?;
    let realm = env::var("ZULIP_RUST_LOGOUT_REALM")?;
    let login_path = env::var("ZULIP_RUST_LOGOUT_LOGIN_PATH")?;
    let cache_manifest = PathBuf::from(
        env::var_os("ZULIP_RUST_LOGOUT_CACHE_MANIFEST")
            .ok_or("Logout requires a Django session cache manifest")?,
    );
    logout::router(
        database,
        SessionConfig {
            secret_file: &secret,
            backends: &backends,
            cookie_name: &cookie_name,
            csrf_cookie_name: &csrf_cookie_name,
        },
        logout::Config {
            host,
            realm: &realm,
            login_path: &login_path,
            cache_manifest: &cache_manifest,
            scheme: WebPostScheme::Https,
            languages,
        },
    )
    .await
}

async fn browser_redirect_router(
    database: &str,
    origin: &str,
    desktop_login_path: Option<&str>,
    languages: Option<&str>,
    deactivation_login_path: Option<&str>,
) -> Result<Router, Box<dyn Error>> {
    let secret = PathBuf::from(
        env::var_os("ZULIP_RUST_DJANGO_SECRET_KEY_FILE")
            .ok_or("Browser redirects require a Django signing key")?,
    );
    let subdomain = env::var("ZULIP_RUST_BROWSER_REDIRECT_REALM")?;
    let cookie_name = env::var("ZULIP_RUST_SESSION_COOKIE_NAME")?;
    let csrf_cookie_name = env::var("ZULIP_RUST_CSRF_COOKIE_NAME")?;
    _zulip_backend::http::browser_redirect::router_with_deactivation(
        database,
        SessionConfig {
            secret_file: &secret,
            backends: r#"["zproject.backends.EmailAuthBackend"]"#,
            cookie_name: &cookie_name,
            csrf_cookie_name: &csrf_cookie_name,
        },
        origin,
        &subdomain,
        desktop_login_path,
        languages,
        deactivation_login_path,
    )
    .await
}

async fn browser_login_router(database: &str, policy: &Path) -> Result<Router, Box<dyn Error>> {
    let secret = PathBuf::from(
        env::var_os("ZULIP_RUST_DJANGO_SECRET_KEY_FILE")
            .ok_or("Browser sign-in requires a Django signing key")?,
    );
    let cookie_name = env::var("ZULIP_RUST_SESSION_COOKIE_NAME")?;
    let csrf_cookie_name = env::var("ZULIP_RUST_CSRF_COOKIE_NAME")?;
    let redis = env::var("ZULIP_RUST_REDIS_URL")?;
    let prefix = optional_env("ZULIP_RUST_REDIS_KEY_PREFIX")?.unwrap_or_default();
    _zulip_backend::http::browser_login::router(
        database,
        SessionConfig {
            secret_file: &secret,
            backends: r#"["zproject.backends.EmailAuthBackend"]"#,
            cookie_name: &cookie_name,
            csrf_cookie_name: &csrf_cookie_name,
        },
        RateLimitConfig {
            url: &redis,
            rules: "[]",
            key_prefix: &prefix,
            client_ip_source: ClientIpSource::Unspecified,
            debug_rate_limiting: false,
        },
        policy,
    )
    .await
}

async fn native_browser_login_router(
    database: &str,
    origin: &str,
    external_sign_in: bool,
    (oidc_policy, saml_policy): (Option<&Path>, Option<&Path>),
    github_login: bool,
    gitlab_login: bool,
    google_login: bool,
) -> Result<Router, Box<dyn Error>> {
    let secret = PathBuf::from(
        env::var_os("ZULIP_RUST_DJANGO_SECRET_KEY_FILE")
            .ok_or("Browser sign-in requires a signing key")?,
    );
    let policy = PathBuf::from(
        env::var_os("ZULIP_RUST_PASSWORD_API_KEY_CONFIG")
            .ok_or("Native browser sign-in requires a standalone password policy")?,
    );
    let cookie_name = env::var("ZULIP_RUST_SESSION_COOKIE_NAME")?;
    let csrf_cookie_name = env::var("ZULIP_RUST_CSRF_COOKIE_NAME")?;
    let ldap_policy = env::var_os("ZULIP_RUST_NATIVE_LDAP_POLICY").map(PathBuf::from);
    let backends = match (external_sign_in, ldap_policy.is_some()) {
        (true, true) => {
            r#"["zproject.backends.EmailAuthBackend","zproject.backends.ZulipDummyBackend","zproject.backends.ZulipLDAPAuthBackend"]"#
        }
        (true, false) => {
            r#"["zproject.backends.EmailAuthBackend","zproject.backends.ZulipDummyBackend"]"#
        }
        (false, true) => {
            r#"["zproject.backends.EmailAuthBackend","zproject.backends.ZulipLDAPAuthBackend"]"#
        }
        (false, false) => r#"["zproject.backends.EmailAuthBackend"]"#,
    };
    let redis = env::var("ZULIP_RUST_REDIS_URL")?;
    let prefix = optional_env("ZULIP_RUST_REDIS_KEY_PREFIX")?.unwrap_or_default();
    let messaging = enabled("ZULIP_RUST_CHANNEL_LIST_READ_PILOT")?
        && enabled("ZULIP_RUST_MESSAGE_FETCH_READ")?
        && enabled("ZULIP_RUST_MESSAGE_READ_ONE")?
        && env::var_os("ZULIP_RUST_NATIVE_EVENTS_SECRET_FILE").is_some()
        && env::var_os("ZULIP_RUST_MESSAGE_SEND_CACHE").is_some()
        && optional_env("ZULIP_RUST_WEB_POST_SCHEME")?.as_deref() == Some("https");
    let messaging = if messaging {
        Some(_zulip_backend::http::browser_login::NativeMessaging {
            edits: enabled("ZULIP_RUST_MESSAGE_CONTENT_WRITES")?,
            deletes: env::var_os("ZULIP_RUST_MESSAGE_DELETE_MOBILE_SHARDS").is_some(),
        })
    } else {
        None
    };
    let web_package = native_web_package()?;
    if web_package.is_some() && messaging.is_none() {
        return Err("The native web app requires browser messaging and event queues".into());
    }
    let logout_cache = env::var_os("ZULIP_RUST_REALM_SETTINGS_CACHE_MANIFEST");
    let logout_broker = logout_cache
        .as_ref()
        .map(|_| env::var("ZULIP_RUST_AMQP_URL"))
        .transpose()?;
    let recovery_broker = if enabled("ZULIP_RUST_NATIVE_PASSWORD_RECOVERY")? {
        Some(env::var("ZULIP_RUST_AMQP_URL")?)
    } else {
        None
    };
    let realm_subdomain = optional_env("ZULIP_RUST_NATIVE_BROWSER_REALM")?.unwrap_or_default();
    let ldap_email_profile = env::var_os("ZULIP_RUST_OWN_PROFILE_PILOT_DIR");
    let attachment_directory = env::var_os("ZULIP_RUST_NATIVE_ATTACHMENT_ROOT");
    let thumbnail_renderer = if attachment_directory.is_some() {
        browser_thumbnail_renderer().await?
    } else {
        None
    };
    _zulip_backend::http::browser_login::native_router(
        database,
        SessionConfig {
            secret_file: &secret,
            backends,
            cookie_name: &cookie_name,
            csrf_cookie_name: &csrf_cookie_name,
        },
        RateLimitConfig {
            url: &redis,
            rules: "[]",
            key_prefix: &prefix,
            client_ip_source: ClientIpSource::Unspecified,
            debug_rate_limiting: false,
        },
        origin,
        &policy,
        messaging,
        _zulip_backend::http::browser_login::NativeAssets {
            realm_subdomain: &realm_subdomain,
            ldap_policy: ldap_policy.as_deref(),
            ldap_email_profile: ldap_email_profile.as_deref().map(Path::new),
            serve_server_settings: env::var_os("ZULIP_RUST_PUBLIC_SETTINGS_POLICY").is_none(),
            verify_two_factor: enabled("ZULIP_RUST_NATIVE_BROWSER_TWO_FACTOR")?,
            public_signup: enabled("ZULIP_RUST_NATIVE_SIGNUP")?,
            signup_disposable_domains: env::var_os("ZULIP_RUST_NATIVE_SIGNUP_DISPOSABLE_DOMAINS")
                .is_some(),
            signup_generated_avatars: env::var_os("ZULIP_RUST_AVATAR_UPLOAD_CONFIG").is_some()
                && env::var_os("ZULIP_RUST_OWN_PROFILE_PILOT_DIR").is_some(),
            signup_welcome_delivery: enabled("ZULIP_RUST_NATIVE_WELCOME_DELIVERY")?,
            logout_events: logout_broker.as_deref().zip(logout_cache.as_deref()).map(
                |(url, path)| {
                    (
                        ActivityConfig {
                            url,
                            shards: 1,
                            tornado_routing_file: None,
                        },
                        Path::new(path),
                    )
                },
            ),
            oidc_login: oidc_policy
                .map(_zulip_backend::http::browser_external_auth::native_oidc_login_path)
                .transpose()?,
            saml_login: saml_policy
                .map(_zulip_backend::http::browser_external_auth::native_saml_login_path)
                .transpose()?,
            github_login,
            gitlab_login,
            google_login,
            recovery_activity: recovery_broker.as_deref().map(|url| ActivityConfig {
                url,
                shards: 1,
                tornado_routing_file: None,
            }),
            web_package: web_package.as_deref().map(Path::new),
            embedded_bots: enabled("ZULIP_RUST_NATIVE_EMBEDDED_BOTS")?
                && env::var_os("ZULIP_RUST_BOT_CREATE_CONFIG").is_some(),
            attachment_directory: attachment_directory.as_deref().map(Path::new),
            thumbnail_renderer,
        },
    )
    .await
}

enum BrowserExternalAuth {
    Jwt,
    Handoff,
    Oidc,
    Saml,
    Github,
    Gitlab,
    Google,
}

fn message_summary_policy()
-> Result<Option<_zulip_backend::http::message_summary::Policy>, Box<dyn Error>> {
    use _zulip_backend::http::message_summary::Policy;

    let staged = optional_env("ZULIP_RUST_SUMMARY_CONFIG")?;
    let native = env::var_os("ZULIP_RUST_NATIVE_SUMMARY_POLICY");
    match (staged, native) {
        (Some(_), Some(_)) => Err("Configure only one message summary policy".into()),
        (Some(config), None) => {
            let settings = serde_json::from_str(&config)?;
            let api_key = optional_env("ZULIP_RUST_SUMMARY_API_KEY")?
                .ok_or("Missing ZULIP_RUST_SUMMARY_API_KEY")?;
            Ok(Some(Policy::new(settings, api_key)?))
        }
        (None, Some(path)) => Ok(Some(Policy::native_from_file(Path::new(&path))?)),
        (None, None) => Ok(None),
    }
}

async fn browser_external_auth_router(
    database: &str,
    policy: &Path,
    kind: BrowserExternalAuth,
    native_origin: Option<&str>,
) -> Result<Router, Box<dyn Error>> {
    let secret = PathBuf::from(
        env::var_os("ZULIP_RUST_DJANGO_SECRET_KEY_FILE")
            .ok_or("External browser sign-in requires a Django signing key")?,
    );
    let cookie_name = env::var("ZULIP_RUST_SESSION_COOKIE_NAME")?;
    let csrf_cookie_name = env::var("ZULIP_RUST_CSRF_COOKIE_NAME")?;
    let amqp_url = env::var("ZULIP_RUST_AMQP_URL")?;
    let shards =
        optional_env("ZULIP_RUST_USER_ACTIVITY_SHARDS")?.map_or(Ok(1), |value| value.parse())?;
    let session = SessionConfig {
        secret_file: &secret,
        backends: r#"["zproject.backends.ZulipDummyBackend"]"#,
        cookie_name: &cookie_name,
        csrf_cookie_name: &csrf_cookie_name,
    };
    let activity = ActivityConfig {
        url: &amqp_url,
        shards,
        tornado_routing_file: None,
    };
    use _zulip_backend::http::browser_external_auth;
    let native_browser = if let Some(origin) = native_origin {
        let realm = optional_env("ZULIP_RUST_NATIVE_BROWSER_REALM")?.unwrap_or_default();
        let origin = if realm.is_empty() {
            origin.to_owned()
        } else {
            let host = origin
                .strip_prefix("https://")
                .ok_or("Expected a native HTTPS origin")?;
            format!("https://{realm}.{host}")
        };
        Some((origin, realm))
    } else {
        None
    };
    let native_browser = native_browser
        .as_ref()
        .map(|(origin, realm)| (origin.as_str(), realm.as_str()));
    match kind {
        BrowserExternalAuth::Jwt => {
            if let Some((origin, realm)) = native_browser {
                browser_external_auth::native_jwt_router(
                    database, session, activity, policy, origin, realm,
                )
                .await
            } else {
                browser_external_auth::jwt_router(database, session, activity, policy).await
            }
        }
        BrowserExternalAuth::Handoff => {
            let redis = env::var("ZULIP_RUST_REDIS_URL")?;
            browser_external_auth::handoff_router(
                database,
                session,
                activity,
                &redis,
                policy,
                native_browser,
            )
            .await
        }
        BrowserExternalAuth::Github => {
            let native_browser =
                native_browser.ok_or("GitHub sign-in requires a native HTTPS origin")?;
            let redis = env::var("ZULIP_RUST_REDIS_URL")?;
            browser_external_auth::native_github_router(
                database,
                session,
                activity,
                &redis,
                policy,
                native_browser,
                enabled("ZULIP_RUST_NATIVE_SIGNUP")?,
            )
            .await
        }
        BrowserExternalAuth::Gitlab => {
            let native_browser =
                native_browser.ok_or("GitLab sign-in requires a native HTTPS origin")?;
            let redis = env::var("ZULIP_RUST_REDIS_URL")?;
            browser_external_auth::native_gitlab_router(
                database,
                session,
                activity,
                &redis,
                policy,
                native_browser,
                enabled("ZULIP_RUST_NATIVE_SIGNUP")?,
            )
            .await
        }
        BrowserExternalAuth::Google => {
            let native_browser =
                native_browser.ok_or("Google sign-in requires a native HTTPS origin")?;
            let redis = env::var("ZULIP_RUST_REDIS_URL")?;
            browser_external_auth::native_google_router(
                database,
                session,
                activity,
                &redis,
                policy,
                native_browser,
                enabled("ZULIP_RUST_NATIVE_SIGNUP")?,
            )
            .await
        }
        BrowserExternalAuth::Saml => {
            let native_browser =
                native_browser.ok_or("SAML sign-in requires a native HTTPS origin")?;
            let redis = env::var("ZULIP_RUST_REDIS_URL")?;
            let profiles = env::var_os("ZULIP_RUST_OWN_PROFILE_PILOT_DIR");
            browser_external_auth::native_saml_router(
                database,
                session,
                activity,
                &redis,
                policy,
                native_browser,
                (
                    profiles.as_deref().map(Path::new),
                    enabled("ZULIP_RUST_NATIVE_SIGNUP")?,
                ),
            )
            .await
        }
        BrowserExternalAuth::Oidc => {
            let native_browser =
                native_browser.ok_or("OpenID Connect sign-in requires a native HTTPS origin")?;
            let redis = env::var("ZULIP_RUST_REDIS_URL")?;
            let profiles = env::var_os("ZULIP_RUST_OWN_PROFILE_PILOT_DIR");
            browser_external_auth::native_oidc_router(
                database,
                session,
                activity,
                &redis,
                policy,
                native_browser,
                (
                    profiles.as_deref().map(Path::new),
                    enabled("ZULIP_RUST_NATIVE_SIGNUP")?,
                ),
            )
            .await
        }
    }
}

#[cfg(unix)]
async fn scim_write_router(
    database: &str,
    policy: &Path,
    writes: _zulip_backend::http::scim_reads::GroupWrites,
    user_writes: _zulip_backend::http::scim_reads::UserWrites<'_>,
    user_deactivation_cache: Option<&Path>,
    user_creation_config: Option<(&Path, bool)>,
    disposable_domains: Option<&Path>,
) -> Result<Router, Box<dyn Error>> {
    use _zulip_backend::http::scim_reads;

    let url = env::var("ZULIP_RUST_AMQP_URL")?;
    let shards =
        optional_env("ZULIP_RUST_USER_ACTIVITY_SHARDS")?.map_or(Ok(1), |value| value.parse())?;
    let tornado_routing_file = env::var_os("ZULIP_RUST_TORNADO_ROUTING_FILE").map(PathBuf::from);
    let mut users = scim_reads::UserWrites { ..user_writes };
    if let Some((path, native_mail)) = user_creation_config {
        let emoji_url_base = optional_env("ZULIP_RUST_EMOJI_URL_BASE")?;
        let messages = scheduled_write_config(emoji_url_base.as_deref())?
            .ok_or("SCIM user creation requires the welcome-message settings")?;
        let mut creation = scim_reads::UserCreation::from_file(path, messages)?
            .with_disposable_domains(disposable_domains)?;
        if native_mail {
            creation = creation.with_native_mail(enabled("ZULIP_RUST_NATIVE_WELCOME_DELIVERY")?);
            if let Some((avatar_upload, own_profiles)) =
                env::var_os("ZULIP_RUST_AVATAR_UPLOAD_CONFIG")
                    .zip(env::var_os("ZULIP_RUST_OWN_PROFILE_PILOT_DIR"))
            {
                let storage = _zulip_backend::http::local_images::Config::from_file(Path::new(
                    &avatar_upload,
                ))?;
                let profiles =
                    ProfileReadRehearsal::from_pilot_directory(Path::new(&own_profiles))?;
                creation = creation.with_native_avatar_storage(&storage, &profiles);
            }
        }
        users.creation = Some(creation);
    }
    let (secret, backends, cookie_name, csrf_cookie_name);
    if let Some(cache) = user_deactivation_cache {
        secret = PathBuf::from(
            env::var_os("ZULIP_RUST_DJANGO_SECRET_KEY_FILE")
                .ok_or("SCIM user deactivation requires the Django signing key")?,
        );
        backends = env::var("ZULIP_RUST_DJANGO_AUTH_BACKENDS")?;
        cookie_name = env::var("ZULIP_RUST_SESSION_COOKIE_NAME")?;
        csrf_cookie_name = env::var("ZULIP_RUST_CSRF_COOKIE_NAME")?;
        users.deactivation = Some((
            cache,
            SessionConfig {
                secret_file: &secret,
                backends: &backends,
                cookie_name: &cookie_name,
                csrf_cookie_name: &csrf_cookie_name,
            },
        ));
    }
    scim_reads::router_with_account_writes(
        database,
        policy,
        ActivityConfig {
            url: &url,
            shards,
            tornado_routing_file: tornado_routing_file.as_deref(),
        },
        writes,
        users,
    )
    .await
}

#[cfg(unix)]
fn scim_profile_messages(
    locale_dir: &Path,
    custom_fields: bool,
    native: bool,
) -> Result<Option<_zulip_backend::http::scim_reads::ProfileMessages>, Box<dyn Error>> {
    let roles = enabled("ZULIP_RUST_SCIM_USER_ROLE_NOTIFICATIONS")?;
    let names = enabled("ZULIP_RUST_SCIM_USER_NAME_NOTIFICATIONS")?;
    if !roles && !names && !custom_fields {
        return Ok(None);
    }
    let emoji_url_base = optional_env("ZULIP_RUST_EMOJI_URL_BASE")?;
    let mut settings = scheduled_write_config(emoji_url_base.as_deref())?
        .ok_or("SCIM profile notices require the message-send settings")?;
    if native {
        let bots = settings.cross_realm_bot_emails.get_or_insert_default();
        std::sync::Arc::make_mut(bots).insert("notification-bot@zulip.com".to_owned());
    }
    _zulip_backend::http::scim_reads::ProfileMessages::load(
        settings,
        locale_dir,
        roles,
        names,
        custom_fields,
    )
    .map(Some)
}

fn scheduled_write_config(
    emoji_url_base: Option<&str>,
) -> Result<Option<ScheduledWriteConfig>, Box<dyn Error>> {
    let scheduled_message_writes = enabled("ZULIP_RUST_SCHEDULED_DIRECT_WRITES")?;
    let render_preview = enabled("ZULIP_RUST_MESSAGE_RENDER")?;
    let native_outgoing_webhooks = enabled("ZULIP_RUST_NATIVE_OUTGOING_WEBHOOKS")?;
    let native_embedded_bots = enabled("ZULIP_RUST_NATIVE_EMBEDDED_BOTS")?;
    let native_website_previews = enabled("ZULIP_RUST_NATIVE_WEBSITE_PREVIEWS")?;
    let send_cache = optional_env("ZULIP_RUST_MESSAGE_SEND_CACHE")?
        .map(|value| serde_json::from_str::<_zulip_backend::http::MessageSendCache>(&value))
        .transpose()?;
    let welcome_bot = optional_env("ZULIP_RUST_WELCOME_BOT_EMAIL")?;
    let message_report_bot = optional_env("ZULIP_RUST_MESSAGE_REPORT_BOT_EMAIL")?;
    if native_website_previews && send_cache.is_none() {
        return Err("Native website previews require ZULIP_RUST_MESSAGE_SEND_CACHE".into());
    }
    if (native_outgoing_webhooks || native_embedded_bots) && send_cache.is_none() {
        return Err("Native message-triggered bots require ZULIP_RUST_MESSAGE_SEND_CACHE".into());
    }
    if message_report_bot.is_some() && send_cache.is_none() {
        return Err("Message reporting requires ZULIP_RUST_MESSAGE_SEND_CACHE".into());
    }
    if welcome_bot.is_some() && send_cache.is_none() {
        return Err("Welcome message testing requires ZULIP_RUST_MESSAGE_SEND_CACHE".into());
    }
    Ok(
        if scheduled_message_writes || render_preview || send_cache.is_some() {
            Some(ScheduledWriteConfig {
                alert_word_lowercase: None,
                native_outgoing_webhooks,
                native_embedded_bots,
                native_website_previews,
                message_writes: scheduled_message_writes,
                render_preview,
                send_cache,
                welcome_bot,
                message_report_bot,
                bot_alerts: optional_env("ZULIP_RUST_SCHEDULED_BOT_ALERTS")?
                    .map(|value| {
                        serde_json::from_str::<_zulip_backend::http::BotAlertConfig>(&value)
                    })
                    .transpose()?
                    .map(Into::into),
                inline_image_preview: optional_switch("ZULIP_RUST_SCHEDULED_INLINE_IMAGE_PREVIEW")?,
                video_preview_proxy: env::var_os("ZULIP_RUST_SCHEDULED_VIDEO_PROXY_CONFIG")
                    .map(|path| {
                        _zulip_backend::markdown_media::VideoPreviewProxy::from_file(Path::new(
                            &path,
                        ))
                    })
                    .transpose()?
                    .map(Into::into),
                max_message_length: env::var("ZULIP_RUST_MAX_MESSAGE_LENGTH")?.parse()?,
                reminder_note_limit: optional_env("ZULIP_RUST_REMINDER_NOTE_LIMIT")?
                    .map(|value| value.parse())
                    .transpose()?,
                channels: enabled("ZULIP_RUST_SCHEDULED_CHANNEL_WRITES")?,
                cross_realm_bot_emails: optional_env("ZULIP_RUST_CROSS_REALM_BOT_EMAILS")?
                    .map(|value| serde_json::from_str::<std::collections::HashSet<String>>(&value))
                    .transpose()?
                    .map(Into::into),
                emoji: env::var_os("ZULIP_RUST_SCHEDULED_EMOJI_CODES_FILE")
                    .map(|path| ScheduledEmoji::load(Path::new(&path), emoji_url_base))
                    .transpose()?
                    .map(Into::into),
                realm_urls: serde_json::from_str::<std::collections::HashMap<i32, String>>(
                    optional_env("ZULIP_RUST_SCHEDULED_REALM_URLS")?
                        .as_deref()
                        .unwrap_or("{}"),
                )?
                .into(),
            })
        } else {
            None
        },
    )
}

async fn user_read_router(
    locale_dir: &Path,
    database: &str,
    alert_word_cache_manifest: Option<&Path>,
    alert_word_lowercase_file: Option<&Path>,
    alert_word_posts: bool,
    draft_deletes: bool,
    navigation_view_writes: NavigationViewWrites,
) -> Result<Router, Box<dyn Error>> {
    let external_host = env::var("ZULIP_RUST_EXTERNAL_HOST")?;
    let channel_topics_lowercase_file =
        env::var_os("ZULIP_RUST_CHANNEL_TOPICS_LOWERCASE_FILE").map(PathBuf::from);
    let emoji_url_base = optional_env("ZULIP_RUST_EMOJI_URL_BASE")?;
    let redis_url = optional_env("ZULIP_RUST_REDIS_URL")?;
    let rules = if redis_url.is_some() {
        env::var("ZULIP_RUST_RATE_LIMIT_RULES")?
    } else {
        String::new()
    };
    let key_prefix = optional_env("ZULIP_RUST_REDIS_KEY_PREFIX")?.unwrap_or_default();
    let client_ip_source = match optional_env("ZULIP_RUST_CLIENT_IP_SOURCE")?.as_deref() {
        None => ClientIpSource::Unspecified,
        Some("peer") => ClientIpSource::Peer,
        Some("proxy") => ClientIpSource::Proxy,
        Some(_) => return Err("ZULIP_RUST_CLIENT_IP_SOURCE must be peer or proxy".into()),
    };
    let debug_rate_limiting = match optional_env("ZULIP_RUST_DEBUG_RATE_LIMITING")?.as_deref() {
        None | Some("0") => false,
        Some("1") => true,
        Some(_) => return Err("ZULIP_RUST_DEBUG_RATE_LIMITING must be 0 or 1".into()),
    };
    let amqp_url = optional_env("ZULIP_RUST_AMQP_URL")?;
    let tornado_routing_file = env::var_os("ZULIP_RUST_TORNADO_ROUTING_FILE").map(PathBuf::from);
    if tornado_routing_file.is_some() && amqp_url.is_none() {
        return Err("Tornado routing requires ZULIP_RUST_AMQP_URL".into());
    }
    let saved_snippet_max_content_length =
        match optional_env("ZULIP_RUST_SAVED_SNIPPET_WRITES")?.as_deref() {
            None | Some("0") => None,
            Some("1") => Some(
                optional_env("ZULIP_RUST_MAX_MESSAGE_LENGTH")?
                    .map_or(Ok(10_000), |value| value.parse())?,
            ),
            Some(_) => return Err("ZULIP_RUST_SAVED_SNIPPET_WRITES must be 0 or 1".into()),
        };
    let draft_posts = enabled("ZULIP_RUST_DRAFT_POSTS")?;
    let draft_patches = enabled("ZULIP_RUST_DRAFT_PATCHES")?;
    let draft_writes = if draft_posts || draft_patches {
        let bot_emails = match optional_env("ZULIP_RUST_DRAFT_CROSS_REALM_BOT_EMAILS")? {
            Some(bots) => bots,
            None => env::var("ZULIP_RUST_CROSS_REALM_BOT_EMAILS")?,
        };
        Some(DraftWriteConfig {
            posts: draft_posts,
            patches: draft_patches,
            max_message_length: env::var("ZULIP_RUST_MAX_MESSAGE_LENGTH")?.parse()?,
            cross_realm_bot_emails: serde_json::from_str(&bot_emails)?,
        })
    } else {
        None
    };
    let bot_storage_size_limit = if enabled("ZULIP_RUST_BOT_STORAGE_UPDATES")? {
        Some(env::var("ZULIP_RUST_USER_STATE_SIZE_LIMIT")?.parse()?)
    } else {
        None
    };
    let web_post_scheme = match optional_env("ZULIP_RUST_WEB_POST_SCHEME")?.as_deref() {
        None => None,
        Some("http") => Some(WebPostScheme::Http),
        Some("https") => Some(WebPostScheme::Https),
        Some(_) => return Err("ZULIP_RUST_WEB_POST_SCHEME must be http or https".into()),
    };
    let shards =
        optional_env("ZULIP_RUST_USER_ACTIVITY_SHARDS")?.map_or(Ok(1), |value| value.parse())?;
    let secret_file = env::var_os("ZULIP_RUST_DJANGO_SECRET_KEY_FILE").map(PathBuf::from);
    let backends = if secret_file.is_some() {
        env::var("ZULIP_RUST_DJANGO_AUTH_BACKENDS")?
    } else {
        String::new()
    };
    let linkifier_cache_manifest =
        env::var_os("ZULIP_RUST_LINKIFIER_CACHE_MANIFEST").map(PathBuf::from);
    let realm_emoji_cache_manifest =
        env::var_os("ZULIP_RUST_REALM_EMOJI_CACHE_MANIFEST").map(PathBuf::from);
    let message_interaction_cache_manifest =
        env::var_os("ZULIP_RUST_MESSAGE_INTERACTION_CACHE_MANIFEST").map(PathBuf::from);
    let muted_user_cache_manifest =
        env::var_os("ZULIP_RUST_MUTED_USER_CACHE_MANIFEST").map(PathBuf::from);
    let api_key_cache_manifest =
        env::var_os("ZULIP_RUST_API_KEY_CACHE_MANIFEST").map(PathBuf::from);
    let user_settings_cache_manifest =
        env::var_os("ZULIP_RUST_USER_SETTINGS_CACHE_MANIFEST").map(PathBuf::from);
    let web_package = native_web_package()?;
    let cookie_name = optional_env("ZULIP_RUST_SESSION_COOKIE_NAME")?;
    let csrf_cookie_name = optional_env("ZULIP_RUST_CSRF_COOKIE_NAME")?;
    let own_profile_rehearsal = env::var_os("ZULIP_RUST_OWN_PROFILE_PILOT_DIR")
        .map(|directory| {
            if secret_file.is_none() || redis_url.is_none() {
                return Err("Own-profile pilot requires signed sessions and Redis");
            }
            ProfileReadRehearsal::from_pilot_directory(Path::new(&directory))
                .map_err(|_| "Own-profile pilot bundle could not be loaded")
        })
        .transpose()?;
    let presence_rehearsal = env::var_os("ZULIP_RUST_SINGLE_PRESENCE_CONFIG")
        .map(|file| {
            if secret_file.is_none() || redis_url.is_none() {
                return Err("Single-presence pilot requires signed sessions and Redis");
            }
            _zulip_backend::http::single_presence::PresenceRehearsal::from_file(Path::new(&file))
                .map_err(|_| "Single-presence pilot settings could not be loaded")
        })
        .transpose()?;
    let realm_presence_rehearsal = env::var_os("ZULIP_RUST_REALM_PRESENCE_CONFIG")
        .map(|file| {
            if secret_file.is_none() || redis_url.is_none() {
                return Err("Realm-presence pilot requires signed sessions and Redis");
            }
            let shared = _zulip_backend::http::single_presence::PresenceRehearsal::from_file(
                Path::new(&file),
            )
            .map_err(|_| "Realm-presence pilot settings could not be loaded")?;
            Ok(_zulip_backend::http::realm_presence::Rehearsal {
                group_limits: shared.group_limits,
                offset_seconds: shared.offset_seconds,
                clock: std::time::SystemTime::now,
            })
        })
        .transpose()?;
    let own_subscription_threshold = match optional_env("ZULIP_RUST_OWN_SUBSCRIPTION_THRESHOLD")? {
        None => None,
        Some(value) => {
            if secret_file.is_none() || redis_url.is_none() {
                return Err("Own-subscriptions pilot requires signed sessions and Redis".into());
            }
            Some(
                value
                    .parse::<i64>()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or("Own-subscriptions threshold must be a positive integer")?,
            )
        }
    };
    let peer_profile_rehearsal = env::var_os("ZULIP_RUST_PEER_PROFILE_PILOT_DIR")
        .map(|dir| {
            if secret_file.is_none() || redis_url.is_none() {
                return Err("Peer-profile pilot requires signed sessions and Redis");
            }
            _zulip_backend::http::own_profile::ProfileReadRehearsal::from_pilot_directory(
                Path::new(&dir),
            )
            .map_err(|_| "Peer-profile pilot bundle could not be loaded")
        })
        .transpose()?;
    let peer_email_rehearsal = env::var_os("ZULIP_RUST_PEER_EMAIL_PILOT_DIR")
        .map(|dir| {
            if secret_file.is_none() || redis_url.is_none() {
                return Err("Peer-email pilot requires signed sessions and Redis");
            }
            _zulip_backend::http::peer_profile_card::EmailRehearsal::from_pilot_directory(
                Path::new(&dir),
            )
            .map_err(|_| "Peer-email pilot bundle could not be loaded")
        })
        .transpose()?;
    let directory_rehearsal = env::var_os("ZULIP_RUST_USER_DIRECTORY_PILOT_DIR")
        .map(|dir| {
            if secret_file.is_none() || redis_url.is_none() {
                return Err("User-directory pilot requires signed sessions and Redis");
            }
            _zulip_backend::http::user_directory::Rehearsal::from_pilot_directory(Path::new(&dir))
                .map_err(|_| "User-directory pilot bundle could not be loaded")
        })
        .transpose()?;
    let channel_icon_rehearsal = env::var_os("ZULIP_RUST_LOCAL_CHANNEL_ICON_CONFIG")
        .map(|config| {
            if secret_file.is_none() || redis_url.is_none() {
                return Err("Local channel icon pilot requires signed sessions and Redis");
            }
            _zulip_backend::http::channel_icon::Rehearsal::from_local_file(Path::new(&config))
                .map_err(|_| "Local channel icon pilot configuration could not be loaded")
        })
        .transpose()?;
    let invitation_policy = match env::var_os("ZULIP_RUST_INVITATION_READ_POLICY") {
        None => None,
        Some(path) => {
            #[cfg(unix)]
            {
                Some(
                    _zulip_backend::http::public_settings::SettingsPolicy::from_file(Path::new(
                        &path,
                    ))?
                    .branding,
                )
            }
            #[cfg(not(unix))]
            {
                drop(path);
                return Err("Invitation-list pilot requires Unix".into());
            }
        }
    };
    if invitation_policy.as_ref().is_some_and(|policy| {
        policy.external_host != external_host
            || !matches!(policy.external_uri_scheme.as_str(), "http://" | "https://")
    }) {
        return Err("Invitation-list policy does not match the authorized deployment host".into());
    }
    let native_invitation_email = enabled("ZULIP_RUST_NATIVE_INVITATION_EMAIL")?;
    let native_invitation_reminders = enabled("ZULIP_RUST_NATIVE_INVITATION_REMINDERS")?;
    let invite_resend_policy = env::var_os("ZULIP_RUST_INVITE_RESEND_POLICY")
        .map(|path| {
            _zulip_backend::http::invite_resend::Policy::from_file(Path::new(&path))?
                .with_native_mail(native_invitation_email, native_invitation_reminders)
        })
        .transpose()?;
    if native_invitation_email && invite_resend_policy.is_none() {
        return Err("Native invitation email requires an invitation email policy".into());
    }
    if native_invitation_email {
        let origin = env::var("ZULIP_RUST_NATIVE_BROWSER_ORIGIN")?;
        if invitation_policy
            .as_ref()
            .is_none_or(|policy| policy.root_domain_uri != origin)
        {
            return Err(
                "Native invitation links require the configured HTTPS browser origin".into(),
            );
        }
    }
    let scheduled_writes = scheduled_write_config(emoji_url_base.as_deref())?;
    let native_events_secret =
        env::var_os("ZULIP_RUST_NATIVE_EVENTS_SECRET_FILE").map(PathBuf::from);
    let ldap_policy = env::var_os("ZULIP_RUST_NATIVE_LDAP_POLICY");
    let ldap_realm = optional_env("ZULIP_RUST_NATIVE_BROWSER_REALM")?.unwrap_or_default();
    let mut external_signup = Vec::new();
    if enabled("ZULIP_RUST_NATIVE_SIGNUP")? {
        use _zulip_backend::http::browser_external_auth::{
            native_oidc_signup_policy, native_saml_signup_policy, native_social_signup_policy,
        };
        if let Some(policy) = env::var_os("ZULIP_RUST_BROWSER_OIDC_POLICY") {
            external_signup.push(native_oidc_signup_policy(Path::new(&policy))?);
        }
        if let Some(policy) = env::var_os("ZULIP_RUST_BROWSER_SAML_POLICY") {
            external_signup.push(native_saml_signup_policy(Path::new(&policy))?);
        }
        for (provider, key) in [
            ("google", "ZULIP_RUST_BROWSER_GOOGLE_POLICY"),
            ("github", "ZULIP_RUST_BROWSER_GITHUB_POLICY"),
            ("gitlab", "ZULIP_RUST_BROWSER_GITLAB_POLICY"),
        ] {
            if let Some(policy) = env::var_os(key) {
                external_signup.push(native_social_signup_policy(Path::new(&policy), provider)?);
            }
        }
    }
    router_with_signup_policy(
        locale_dir,
        UserReadConfig {
            database,
            ldap_policy: ldap_policy
                .as_deref()
                .map(|path| (Path::new(path), ldap_realm.as_str())),
            native_events_secret: native_events_secret.as_deref(),
            native_missed_email: enabled("ZULIP_RUST_NATIVE_MISSED_EMAIL")?,
            alert_word_cache_manifest,
            linkifier_cache_manifest: linkifier_cache_manifest.as_deref(),
            realm_emoji_upload: env::var_os("ZULIP_RUST_REALM_EMOJI_UPLOAD_CONFIG")
                .map(|path| _zulip_backend::http::local_images::Config::from_file(Path::new(&path)))
                .transpose()?,
            realm_emoji_cache_manifest: realm_emoji_cache_manifest.as_deref(),
            user_settings_cache_manifest: user_settings_cache_manifest.as_deref(),
            native_web_package: web_package.as_deref().map(Path::new),
            native_signup: enabled("ZULIP_RUST_NATIVE_SIGNUP")?,
            api_key_cache_manifest: api_key_cache_manifest.as_deref(),
            muted_user_cache_manifest: muted_user_cache_manifest.as_deref(),
            message_interaction_cache_manifest: message_interaction_cache_manifest.as_deref(),
            default_channels_writes: enabled("ZULIP_RUST_DEFAULT_CHANNEL_WRITES")?,
            alert_word_lowercase_file,
            alert_word_posts,
            draft_deletes,
            draft_writes,
            dm_pin_writes: enabled("ZULIP_RUST_DM_PIN_WRITES")?,
            user_topic_writes: enabled("ZULIP_RUST_USER_TOPIC_WRITES")?,
            reminder_deletes: enabled("ZULIP_RUST_REMINDER_DELETES")?,
            scheduled_message_deletes: enabled("ZULIP_RUST_SCHEDULED_MESSAGE_DELETES")?,
            scheduled_writes,
            scheduled_message_reschedules: enabled("ZULIP_RUST_SCHEDULED_MESSAGE_RESCHEDULES")?,
            bot_storage_deletes: enabled("ZULIP_RUST_BOT_STORAGE_DELETES")?,
            bot_storage_size_limit,
            navigation_view_posts: navigation_view_writes.posts,
            navigation_view_details: navigation_view_writes.details,
            web_post_scheme,
            saved_snippet_max_content_length,
            external_host: &external_host,
            user_group_read_pilot: enabled("ZULIP_RUST_USER_GROUP_READ_PILOT")?,
            user_group_detail_read_pilot: enabled("ZULIP_RUST_USER_GROUP_DETAIL_READ_PILOT")?,
            user_group_membership_read_pilot: enabled(
                "ZULIP_RUST_USER_GROUP_MEMBERSHIP_READ_PILOT",
            )?,
            channel_id_read_pilot: enabled("ZULIP_RUST_CHANNEL_ID_READ_PILOT")?,
            channel_email: optional_env("ZULIP_RUST_CHANNEL_EMAIL_GATEWAY")?
                .map(|config| serde_json::from_str(&config))
                .transpose()?,
            own_profile_rehearsal,
            peer_profile_rehearsal,
            peer_email_rehearsal,
            directory_rehearsal,
            channel_icon_rehearsal,
            presence_rehearsal,
            realm_presence_rehearsal,
            own_subscription_threshold,
            own_subscription_write_limit: optional_env("ZULIP_RUST_OWN_SUBSCRIPTION_WRITE_LIMIT")?
                .map(|value| value.parse())
                .transpose()?,
            user_status_read_pilot: enabled("ZULIP_RUST_USER_STATUS_READ_PILOT")?,
            user_status_writes: enabled("ZULIP_RUST_USER_STATUS_WRITES")?,
            user_status_emoji: match env::var_os("ZULIP_RUST_USER_STATUS_EMOJI_CODES_FILE") {
                Some(path) => Some(Arc::new(ScheduledEmoji::load(Path::new(&path), None)?)),
                None if enabled("ZULIP_RUST_USER_STATUS_BUILTIN_EMOJI")? => {
                    Some(Arc::new(ScheduledEmoji::builtin()?))
                }
                None => None,
            },
            presence_writes: optional_env("ZULIP_RUST_PRESENCE_WRITE_CONFIG")?
                .map(|value| serde_json::from_str(&value))
                .transpose()?,
            subscription_status_read_pilot: enabled("ZULIP_RUST_SUBSCRIPTION_STATUS_READ_PILOT")?,
            subscription_writes: enabled("ZULIP_RUST_SUBSCRIPTION_WRITES")?,
            subscribed_channels_read_pilot: enabled("ZULIP_RUST_SUBSCRIBED_CHANNELS_READ_PILOT")?,
            channel_members_read_pilot: enabled("ZULIP_RUST_CHANNEL_MEMBERS_READ_PILOT")?,
            channel_details_read_pilot: enabled("ZULIP_RUST_CHANNEL_DETAILS_READ_PILOT")?,
            channel_list_read_pilot: enabled("ZULIP_RUST_CHANNEL_LIST_READ_PILOT")?,
            read_receipts_read_pilot: enabled("ZULIP_RUST_READ_RECEIPTS_READ_PILOT")?,
            message_flag_writes: enabled("ZULIP_RUST_MESSAGE_FLAG_WRITES")?,
            message_read_mobile_shards: optional_env("ZULIP_RUST_MESSAGE_READ_MOBILE_SHARDS")?
                .map(|shards| shards.parse())
                .transpose()?,
            message_history_read_pilot: enabled("ZULIP_RUST_MESSAGE_HISTORY")?,
            message_read_one: enabled("ZULIP_RUST_MESSAGE_READ_ONE")?,
            message_content_writes: enabled("ZULIP_RUST_MESSAGE_CONTENT_WRITES")?,
            message_delete_mobile_shards: optional_env("ZULIP_RUST_MESSAGE_DELETE_MOBILE_SHARDS")?
                .map(|value| value.parse())
                .transpose()?,
            message_narrow_matches: enabled("ZULIP_RUST_MESSAGE_NARROW_MATCHES")?,
            message_fetch_read: enabled("ZULIP_RUST_MESSAGE_FETCH_READ")?,
            message_summary: message_summary_policy()?,
            self_hosted_billing_without_bouncer: enabled(
                "ZULIP_RUST_SELF_HOSTED_BILLING_WITHOUT_BOUNCER",
            )?,
            self_hosted_billing_redirect_without_2fa: enabled(
                "ZULIP_RUST_SELF_HOSTED_BILLING_REDIRECT_WITHOUT_2FA",
            )?,
            bot_read_pilot: enabled("ZULIP_RUST_BOT_READS")?,
            export_consents_read_pilot: enabled("ZULIP_RUST_EXPORT_CONSENTS_READ_PILOT")?,
            attachment_upload: env::var_os("ZULIP_RUST_ATTACHMENT_UPLOAD_CONFIG")
                .map(|path| {
                    _zulip_backend::http::attachment_upload::Config::from_file(Path::new(&path))
                })
                .transpose()?,
            attachment_delete_config: env::var_os("ZULIP_RUST_ATTACHMENT_DELETE_CONFIG")
                .as_deref()
                .map(Path::new),
            local_export_delete_root: env::var_os("ZULIP_RUST_LOCAL_EXPORT_DELETE_ROOT")
                .as_deref()
                .map(Path::new),
            realm_export_queue: match optional_env("ZULIP_RUST_REALM_EXPORT_QUEUE")?.as_deref() {
                None => None,
                Some("deferred_work") => Some("deferred_work"),
                Some("deferred_work_high_latency") => Some("deferred_work_high_latency"),
                Some(_) => return Err("Invalid realm export queue".into()),
            },
            local_export_origins: optional_env("ZULIP_RUST_LOCAL_EXPORT_ORIGINS")?
                .map(|config| serde_json::from_str(&config))
                .transpose()?
                .unwrap_or_default(),
            realm_domain_writes: enabled("ZULIP_RUST_REALM_DOMAIN_WRITES")?,
            realm_user_default_writes: enabled("ZULIP_RUST_REALM_USER_DEFAULT_WRITES")?,
            device_writes: enabled("ZULIP_RUST_DEVICE_WRITES")?,
            local_push_token_writes: enabled("ZULIP_RUST_LOCAL_PUSH_TOKEN_WRITES")?,
            bot_create_policy: match env::var_os("ZULIP_RUST_BOT_CREATE_CONFIG") {
                Some(path) => {
                    let policy =
                        _zulip_backend::http::bot_create::Policy::from_file(Path::new(&path))?;
                    let policy = if enabled("ZULIP_RUST_NATIVE_EMBEDDED_BOTS")? {
                        let origin = optional_env("ZULIP_RUST_NATIVE_GIPHY_ORIGIN")?
                            .unwrap_or_else(|| "https://api.giphy.com".to_owned());
                        let ca_bundle = optional_env("ZULIP_RUST_NATIVE_GIPHY_CA_BUNDLE")?
                            .unwrap_or_else(|| "/etc/ssl/certs/ca-certificates.crt".to_owned());
                        policy
                            .with_giphy_provider(&origin, ca_bundle)
                            .map_err(|error| error.to_string())?
                    } else {
                        policy
                    };
                    Some(policy)
                }
                None => None,
            },
            user_create_policy: env::var_os("ZULIP_RUST_USER_CREATE_CONFIG")
                .map(|path| {
                    let policy =
                        _zulip_backend::http::user_create::Policy::from_file(Path::new(&path))?;
                    let domains = env::var_os("ZULIP_RUST_NATIVE_SIGNUP_DISPOSABLE_DOMAINS");
                    Ok::<_, Box<dyn Error>>(
                        policy
                            .with_native_mail(enabled("ZULIP_RUST_NATIVE_ACCOUNT_EMAIL")?)
                            .with_welcome_delivery(enabled("ZULIP_RUST_NATIVE_WELCOME_DELIVERY")?)
                            .with_native_disposable_domains(domains.as_deref().map(Path::new))?,
                    )
                })
                .transpose()?,
            dev_api_key_policy: env::var_os("ZULIP_RUST_DEV_API_KEY_CONFIG")
                .map(|path| _zulip_backend::http::dev_api_key::Policy::from_file(Path::new(&path)))
                .transpose()?,
            password_api_key_policy: env::var_os("ZULIP_RUST_PASSWORD_API_KEY_CONFIG")
                .map(|path| {
                    _zulip_backend::http::password_api_key::Policy::from_file(Path::new(&path))
                })
                .transpose()?,
            api_jwt_policy: match (
                env::var_os("ZULIP_RUST_API_JWT_CONFIG"),
                enabled("ZULIP_RUST_NATIVE_API_JWT")?,
            ) {
                (Some(_), true) => {
                    return Err("Configure only one JWT API-key exchange policy".into());
                }
                (Some(path), false) => Some(_zulip_backend::http::api_jwt::Policy::from_file(
                    Path::new(&path),
                )?),
                (None, true) => {
                    let path = env::var_os("ZULIP_RUST_BROWSER_JWT_POLICY")
                        .ok_or("Native JWT API-key exchange requires the browser JWT policy")?;
                    Some(
                        _zulip_backend::http::browser_external_auth::native_api_jwt_policy(
                            Path::new(&path),
                        )?,
                    )
                }
                (None, false) => None,
            },
            push_e2ee_test_policy: match (
                env::var_os("ZULIP_RUST_E2EE_PUSH_TEST_CONFIG"),
                env::var_os("ZULIP_RUST_NATIVE_E2EE_PUSH_CACHE_MANIFEST"),
            ) {
                (Some(_), Some(_)) => {
                    return Err("Configure only one encrypted push test policy".into());
                }
                (Some(path), None) => Some(
                    _zulip_backend::http::push_e2ee_test::Policy::from_file(Path::new(&path))?,
                ),
                (None, Some(path)) => Some(_zulip_backend::http::push_e2ee_test::Policy::new(
                    &env::var("ZULIP_RUST_REDIS_URL")?,
                    &optional_env("ZULIP_RUST_REDIS_KEY_PREFIX")?.unwrap_or_default(),
                    Path::new(&path),
                )?),
                (None, None) => None,
            },
            push_test_policy: env::var_os("ZULIP_RUST_PUSH_TEST_CONFIG")
                .map(|path| _zulip_backend::http::push_test::Policy::from_file(Path::new(&path)))
                .transpose()?,
            push_registration_mobile_shards: optional_env(
                "ZULIP_RUST_PUSH_REGISTRATION_MOBILE_SHARDS",
            )?
            .map(|value| value.parse::<std::num::NonZeroU32>())
            .transpose()?,
            group_metadata_writes: enabled("ZULIP_RUST_GROUP_METADATA_WRITES")?,
            group_subgroups_writes: enabled("ZULIP_RUST_GROUP_SUBGROUPS_WRITES")?,
            group_deactivate_writes: enabled("ZULIP_RUST_GROUP_DEACTIVATE_WRITES")?,
            group_create_writes: enabled("ZULIP_RUST_GROUP_CREATE_WRITES")?,
            channel_create_writes: enabled("ZULIP_RUST_CHANNEL_CREATE_WRITES")?,
            channel_mutation_writes: enabled("ZULIP_RUST_CHANNEL_MUTATION_WRITES")?,
            attachment_urls: enabled("ZULIP_RUST_ATTACHMENT_URLS")?,
            thumbnail_readiness: env::var_os("ZULIP_RUST_THUMBNAIL_READINESS_CONFIG")
                .map(|path| -> Result<_, Box<dyn Error>> {
                    _zulip_backend::thumbnail_status::ThumbnailReadinessConfig::from_export(
                        &std::fs::read(path)?,
                    )
                    .ok_or_else(|| "Invalid thumbnail readiness configuration".into())
                })
                .transpose()?,
            group_membership_writes: enabled("ZULIP_RUST_GROUP_MEMBERSHIP_WRITES")?,
            realm_playground_writes: enabled("ZULIP_RUST_REALM_PLAYGROUND_WRITES")?,
            channel_folder_writes: enabled("ZULIP_RUST_CHANNEL_FOLDER_WRITES")?,
            profile_field_writes: enabled("ZULIP_RUST_PROFILE_FIELD_WRITES")?,
            profile_data_writes: enabled("ZULIP_RUST_PROFILE_DATA_WRITES")?,
            typing_channel_limit: optional_env("ZULIP_RUST_TYPING_CHANNEL_LIMIT")?
                .map(|limit| limit.parse())
                .transpose()?,
            user_name_cache_manifest: env::var_os("ZULIP_RUST_USER_NAME_CACHE_MANIFEST")
                .as_deref()
                .map(Path::new),
            avatar_upload: env::var_os("ZULIP_RUST_AVATAR_UPLOAD_CONFIG")
                .map(|path| _zulip_backend::http::local_images::Config::from_file(Path::new(&path)))
                .transpose()?,
            channel_icon_upload: env::var_os("ZULIP_RUST_CHANNEL_ICON_UPLOAD_CONFIG")
                .map(|path| _zulip_backend::http::local_images::Config::from_file(Path::new(&path)))
                .transpose()?,
            avatar_upload_cache_manifest: env::var_os("ZULIP_RUST_AVATAR_UPLOAD_CACHE_MANIFEST")
                .as_deref()
                .map(Path::new),
            avatar_reset_cache_manifest: env::var_os("ZULIP_RUST_AVATAR_RESET_CACHE_MANIFEST")
                .as_deref()
                .map(Path::new),
            avatar_changes_disabled: enabled("ZULIP_RUST_AVATAR_CHANGES_DISABLED")?,
            bigbluebutton_links: enabled("ZULIP_RUST_BIGBLUEBUTTON_LINKS")?,
            oauth_video_call_policy: env::var_os("ZULIP_RUST_OAUTH_VIDEO_CALL_CONFIG")
                .map(|path| {
                    _zulip_backend::http::oauth_video_call::Policy::from_file(Path::new(&path))
                })
                .transpose()?,
            onboarding_write_policy: env::var_os("ZULIP_RUST_ONBOARDING_WRITE_CONFIG")
                .map(|path| {
                    _zulip_backend::http::onboarding_write::Policy::from_file(Path::new(&path))
                })
                .transpose()?,
            realm_deactivate_policy: env::var_os("ZULIP_RUST_REALM_DEACTIVATE_CONFIG")
                .map(|path| {
                    _zulip_backend::http::realm_deactivate::Policy::from_file(Path::new(&path))
                })
                .transpose()?,
            event_register_policy: env::var_os("ZULIP_RUST_EVENT_REGISTER_CONFIG")
                .map(|path| {
                    _zulip_backend::http::event_register::Policy::from_file(Path::new(&path))
                })
                .transpose()?,
            video_call_policy: env::var_os("ZULIP_RUST_VIDEO_CALL_CONFIG")
                .map(|path| {
                    _zulip_backend::http::video_call_create::Policy::from_file(Path::new(&path))
                })
                .transpose()?,
            user_deactivation_cache_manifest: env::var_os(
                "ZULIP_RUST_USER_DEACTIVATE_CACHE_MANIFEST",
            )
            .as_deref()
            .map(Path::new),
            user_deactivation_session_cache_prefix: env::var(
                "ZULIP_RUST_USER_DEACTIVATE_SESSION_CACHE_PREFIX",
            )
            .ok()
            .as_deref(),
            user_reactivation_cache_manifest: env::var_os(
                "ZULIP_RUST_USER_REACTIVATE_CACHE_MANIFEST",
            )
            .as_deref()
            .map(Path::new),
            bot_settings_cache_manifest: env::var_os("ZULIP_RUST_BOT_SETTINGS_CACHE_MANIFEST")
                .as_deref()
                .map(Path::new),
            realm_settings_cache_manifest: env::var_os("ZULIP_RUST_REALM_SETTINGS_CACHE_MANIFEST")
                .as_deref()
                .map(Path::new),
            realm_asset_upload: env::var_os("ZULIP_RUST_REALM_ASSET_UPLOAD_CONFIG")
                .map(|path| {
                    _zulip_backend::http::realm_asset_upload::Config::from_file(Path::new(&path))
                })
                .transpose()?,
            realm_asset_cache_manifest: env::var_os("ZULIP_RUST_REALM_ASSET_CACHE_MANIFEST")
                .as_deref()
                .map(Path::new),
            realm_asset_policy: env::var_os("ZULIP_RUST_REALM_ASSET_POLICY")
                .map(|path| _zulip_backend::http::realm_assets::Policy::from_file(Path::new(&path)))
                .transpose()?,
            invite_resend_policy,
            invitation_policy,
            invitation_writes: enabled("ZULIP_RUST_INVITATION_WRITES")?,
            multiuse_invite_default_minutes: optional_env(
                "ZULIP_RUST_MULTIUSE_INVITE_DEFAULT_MINUTES",
            )?
            .map(|value| value.parse::<i32>())
            .transpose()?,
            channel_topics_lowercase_file: channel_topics_lowercase_file.as_deref(),
            emoji_url_base: emoji_url_base.as_deref(),
            rate_limit: redis_url.as_deref().map(|url| RateLimitConfig {
                url,
                key_prefix: &key_prefix,
                rules: &rules,
                client_ip_source,
                debug_rate_limiting,
            }),
            activity: amqp_url.as_deref().map(|url| ActivityConfig {
                url,
                shards,
                tornado_routing_file: tornado_routing_file.as_deref(),
            }),
            session: secret_file.as_deref().map(|secret_file| SessionConfig {
                secret_file,
                backends: &backends,
                cookie_name: cookie_name.as_deref().unwrap_or("sessionid"),
                csrf_cookie_name: csrf_cookie_name.as_deref().unwrap_or("csrftoken"),
            }),
        },
        external_signup,
    )
    .await
}

fn optional_env(name: &str) -> Result<Option<String>, env::VarError> {
    match env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(env::VarError::NotPresent) => Ok(None),
        Err(error) => Err(error),
    }
}

fn native_web_package() -> Result<Option<String>, env::VarError> {
    Ok(optional_env("ZULIP_RUST_NATIVE_WEB_PACKAGE")?.filter(|path| !path.is_empty()))
}

fn enabled(name: &str) -> Result<bool, Box<dyn Error>> {
    Ok(optional_switch(name)?.unwrap_or(false))
}

fn optional_switch(name: &str) -> Result<Option<bool>, Box<dyn Error>> {
    match optional_env(name)?.as_deref() {
        None => Ok(None),
        Some("0") => Ok(Some(false)),
        Some("1") => Ok(Some(true)),
        Some(_) => Err(format!("{name} must be 0 or 1").into()),
    }
}
