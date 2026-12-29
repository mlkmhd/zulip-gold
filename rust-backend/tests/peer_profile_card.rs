#![cfg(all(feature = "http", target_os = "linux"))]

use _zulip_backend::http::peer_profile_card::{ProfileCard, success_body};
use serde::Deserialize;
use serde_json::Value;
use std::{
    env, fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
struct Case {
    label: String,
    facts: ProfileCard,
    expected: Value,
}

#[test]
#[ignore = "requires a disposable Django profile fixture"]
fn peer_cards_match_django() {
    let root = PathBuf::from(env::var_os("ZULGOLD_FIXTURE_ROOT").unwrap())
        .canonicalize()
        .unwrap();
    let tmp = env::temp_dir().canonicalize().unwrap();
    assert!(root.starts_with(&tmp) && root != tmp);
    assert_eq!(
        fs::metadata(&root).unwrap().permissions().mode() & 0o777,
        0o700
    );
    let cases: Vec<Case> =
        serde_json::from_reader(fs::File::open(root.join("peer-profile-card.json")).unwrap())
            .unwrap();
    assert_eq!(cases.len(), 8);
    for Case {
        label,
        facts,
        expected,
    } in cases
    {
        let wire = success_body(&facts).unwrap();
        assert_eq!(wire.last(), Some(&b'\n'));
        let actual: Value = serde_json::from_slice(&wire).unwrap();
        assert_eq!(actual, expected, "{label}");
        assert!(actual["user"].get("max_message_id").is_none());
    }
    eprintln!("8 authorized peer card projections match actual synthetic Django HTTP responses.");
}

#[derive(Deserialize)]
struct DbCase {
    label: String,
    actor: i32,
    realm: i32,
    target: i32,
    include_fields: bool,
    client_gravatar: bool,
    expected: Value,
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL seed with synthetic accounts"]
async fn authorized_database_snapshots_match_django() {
    use _zulip_backend::http::{
        own_profile::ProfileReadRehearsal,
        peer_profile_card::{
            CardSelection, EmailRehearsal, ReadError, read_email_with_runtime_presentation,
            read_numeric_with_runtime_presentation,
        },
    };
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    use tokio_postgres::{Config, NoTls};

    let root = PathBuf::from(env::var_os("ZULGOLD_FIXTURE_ROOT").unwrap())
        .canonicalize()
        .unwrap();
    let tmp = env::temp_dir().canonicalize().unwrap();
    let meta = fs::symlink_metadata(&root).unwrap();
    assert!(root.starts_with(&tmp) && root != tmp);
    assert_eq!(meta.permissions().mode() & 0o777, 0o700);
    let sock = root.join("pg-sock");
    let socket = fs::symlink_metadata(sock.join(".s.PGSQL.55439")).unwrap();
    assert!(socket.file_type().is_socket());
    assert_eq!(socket.uid(), meta.uid());

    let cases: Vec<DbCase> =
        serde_json::from_reader(fs::File::open(root.join("peer-profile-db.json")).unwrap())
            .unwrap();
    assert_eq!(cases.len(), 15);
    let (mut client, connection) = Config::new()
        .host_path(sock)
        .port(55439)
        .user("fixture")
        .dbname("zulip_test")
        .connect(NoTls)
        .await
        .unwrap();
    let connected = tokio::spawn(connection);
    let tx = client
        .build_transaction()
        .read_only(true)
        .start()
        .await
        .unwrap();
    assert!(tx.query_one("SELECT inet_server_addr() IS NULL AND current_database() = 'zulip_test' AND current_setting('transaction_read_only') = 'on'", &[])
        .await.unwrap().get::<_, bool>(0));
    let policy =
        ProfileReadRehearsal::from_pilot_directory(&root.join("peer-avatar-policy")).unwrap();
    for case in &cases {
        let card = read_numeric_with_runtime_presentation(
            &tx,
            CardSelection {
                actor: case.actor,
                realm: case.realm,
                target: case.target,
                include_fields: case.include_fields,
                client_gravatar: case.client_gravatar,
            },
            &policy,
        )
        .await;
        let card = match case.expected.get("msg").and_then(Value::as_str) {
            Some("Insufficient permission") => {
                assert!(
                    matches!(card, Err(ReadError::InsufficientPermission)),
                    "{}",
                    case.label
                );
                continue;
            }
            Some("No such user") => {
                assert!(card.unwrap().is_none(), "{}", case.label);
                continue;
            }
            _ => card.unwrap().unwrap(),
        };
        let actual: Value = serde_json::from_slice(&success_body(&card).unwrap()).unwrap();
        assert_eq!(actual, case.expected, "{}", case.label);
    }
    let case = &cases[0];
    assert!(
        read_numeric_with_runtime_presentation(
            &tx,
            CardSelection {
                actor: case.actor,
                realm: -1,
                target: case.target,
                include_fields: true,
                client_gravatar: true,
            },
            &policy
        )
        .await
        .unwrap()
        .is_none()
    );
    #[derive(Deserialize)]
    struct EmailCase {
        label: String,
        actor: i32,
        realm: i32,
        target: String,
        expected: Value,
    }
    let email_cases: Vec<EmailCase> =
        serde_json::from_reader(fs::File::open(root.join("peer-profile-email.json")).unwrap())
            .unwrap();
    assert_eq!(email_cases.len(), 10);
    for case in email_cases {
        let card = read_email_with_runtime_presentation(
            &tx,
            CardSelection {
                actor: case.actor,
                realm: case.realm,
                target: case.target.as_str(),
                include_fields: true,
                client_gravatar: false,
            },
            &policy,
        )
        .await;
        match case.expected.get("msg").and_then(Value::as_str) {
            Some("Insufficient permission") => assert!(
                matches!(card, Err(ReadError::InsufficientPermission)),
                "{}",
                case.label
            ),
            Some("No such user") => assert!(card.unwrap().is_none(), "{}", case.label),
            _ => {
                let actual: Value =
                    serde_json::from_slice(&success_body(&card.unwrap().unwrap()).unwrap())
                        .unwrap();
                assert_eq!(actual, case.expected, "{}", case.label);
            }
        }
    }
    eprintln!("10 real-email selection cases match Django without changing any email routes.");
    let alias_cases: Vec<EmailCase> =
        serde_json::from_reader(fs::File::open(root.join("peer-profile-dummy.json")).unwrap())
            .unwrap();
    let bundle = root.join("peer-avatar-policy");
    let policy_file = bundle.join("email-policy.json");
    fs::set_permissions(&policy_file, fs::Permissions::from_mode(0o640)).unwrap();
    assert!(EmailRehearsal::from_pilot_directory(&bundle).is_err());
    fs::set_permissions(&policy_file, fs::Permissions::from_mode(0o600)).unwrap();
    let email_policy = EmailRehearsal::from_pilot_directory(&bundle).unwrap();
    assert_eq!(alias_cases.len(), 8);
    let case = &alias_cases[0];
    assert!(matches!(
        email_policy
            .read(
                &tx,
                CardSelection {
                    actor: case.actor,
                    realm: -1,
                    target: case.target.as_str(),
                    include_fields: true,
                    client_gravatar: false,
                }
            )
            .await,
        Err(ReadError::EmailPolicyUnavailable)
    ));
    for case in alias_cases {
        let card = email_policy
            .read(
                &tx,
                CardSelection {
                    actor: case.actor,
                    realm: case.realm,
                    target: case.target.as_str(),
                    include_fields: true,
                    client_gravatar: false,
                },
            )
            .await;
        match case.expected.get("msg").and_then(Value::as_str) {
            Some("Insufficient permission") => assert!(
                matches!(card, Err(ReadError::InsufficientPermission)),
                "{}",
                case.label
            ),
            Some("No such user") => assert!(card.unwrap().is_none(), "{}", case.label),
            _ => {
                let actual: Value =
                    serde_json::from_slice(&success_body(&card.unwrap().unwrap()).unwrap())
                        .unwrap();
                assert_eq!(actual, case.expected, "{}", case.label);
            }
        }
    }
    eprintln!("8 legacy email-alias cases match Django using a validated realm policy bundle.");
    tx.rollback().await.unwrap();
    drop(client);
    connected.await.unwrap().unwrap();
    verify_tcp(&root).await;
    eprintln!(
        "15 numeric peer cases match Django, including guest restrictions, shared channels and absent targets."
    );
}

#[derive(Deserialize)]
struct HttpFixture {
    external_host: String,
    session_cookie: String,
    csrf_cookie: String,
    auth_backends: Value,
    cases: Vec<Transport>,
}
#[derive(Deserialize)]
struct Transport {
    path: String,
    headers: std::collections::BTreeMap<String, String>,
    host: String,
    status: u16,
    body: Value,
    #[serde(default)]
    email: bool,
}

async fn verify_tcp(root: &Path) {
    use _zulip_backend::http::{SessionConfig, UserReadConfig, router_with_user_reads};
    use std::net::SocketAddr;
    let fixture: HttpFixture =
        serde_json::from_reader(fs::File::open(root.join("peer-profile-http.json")).unwrap())
            .unwrap();
    let dsn = format!(
        "host={}/pg-sock port=55439 user=fixture dbname=zulip_test",
        root.display()
    );
    let sign_path = root.join("peer-profile-fixture-signing");
    let backends = fixture.auth_backends.to_string();
    let config = |enabled: bool, email: bool| UserReadConfig {
        database: &dsn,
        native_events_secret: None,
        ldap_policy: None,
        native_missed_email: false,
        native_web_package: None,
        native_signup: false,
        external_host: &fixture.external_host,
        emoji_url_base: None,
        own_profile_rehearsal: None,
        peer_profile_rehearsal: enabled.then(|| {
            _zulip_backend::http::own_profile::ProfileReadRehearsal::from_pilot_directory(
                &root.join("peer-avatar-policy"),
            )
            .unwrap()
        }),
        peer_email_rehearsal: email.then(|| {
            _zulip_backend::http::peer_profile_card::EmailRehearsal::from_pilot_directory(
                &root.join("peer-avatar-policy"),
            )
            .unwrap()
        }),
        directory_rehearsal: None,
        channel_icon_rehearsal: None,
        presence_rehearsal: None,
        realm_presence_rehearsal: None,
        own_subscription_threshold: None,
        own_subscription_write_limit: None,
        user_group_read_pilot: false,
        user_group_detail_read_pilot: false,
        user_group_membership_read_pilot: false,
        channel_id_read_pilot: false,
        channel_email: None,
        user_status_read_pilot: false,
        user_status_writes: false,
        user_status_emoji: None,
        presence_writes: None,
        subscription_status_read_pilot: false,
        subscription_writes: false,
        subscribed_channels_read_pilot: false,
        channel_members_read_pilot: false,
        channel_details_read_pilot: false,
        channel_list_read_pilot: false,
        read_receipts_read_pilot: false,
        message_flag_writes: false,
        message_read_mobile_shards: None,
        message_history_read_pilot: false,
        message_read_one: false,
        message_content_writes: false,
        message_delete_mobile_shards: None,
        message_narrow_matches: false,
        message_fetch_read: false,
        message_summary: None,
        self_hosted_billing_without_bouncer: false,
        self_hosted_billing_redirect_without_2fa: false,
        bot_read_pilot: false,
        export_consents_read_pilot: false,
        local_export_origins: Default::default(),
        realm_export_queue: None,
        local_export_delete_root: None,
        attachment_delete_config: None,
        attachment_upload: None,
        realm_domain_writes: false,
        realm_user_default_writes: false,
        device_writes: false,
        local_push_token_writes: false,
        push_test_policy: None,
        push_e2ee_test_policy: None,
        api_jwt_policy: None,
        password_api_key_policy: None,
        dev_api_key_policy: None,
        user_create_policy: None,
        bot_create_policy: None,
        push_registration_mobile_shards: None,
        group_metadata_writes: false,
        group_subgroups_writes: false,
        group_deactivate_writes: false,
        group_create_writes: false,
        channel_create_writes: false,
        channel_mutation_writes: false,
        attachment_urls: false,
        thumbnail_readiness: None,
        group_membership_writes: false,
        realm_playground_writes: false,
        channel_folder_writes: false,
        profile_field_writes: false,
        profile_data_writes: false,
        typing_channel_limit: None,
        linkifier_cache_manifest: None,
        realm_emoji_upload: None,
        realm_emoji_cache_manifest: None,
        user_settings_cache_manifest: None,
        api_key_cache_manifest: None,
        muted_user_cache_manifest: None,
        message_interaction_cache_manifest: None,
        default_channels_writes: false,
        realm_asset_policy: None,
        bigbluebutton_links: false,
        video_call_policy: None,
        oauth_video_call_policy: None,
        event_register_policy: None,
        realm_deactivate_policy: None,
        onboarding_write_policy: None,
        user_deactivation_cache_manifest: None,
        user_deactivation_session_cache_prefix: None,
        user_reactivation_cache_manifest: None,
        bot_settings_cache_manifest: None,
        realm_settings_cache_manifest: None,
        realm_asset_upload: None,
        realm_asset_cache_manifest: None,
        user_name_cache_manifest: None,
        avatar_upload: None,
        channel_icon_upload: None,
        avatar_upload_cache_manifest: None,
        avatar_reset_cache_manifest: None,
        avatar_changes_disabled: false,
        invite_resend_policy: None,
        invitation_policy: None,
        invitation_writes: false,
        multiuse_invite_default_minutes: None,
        channel_topics_lowercase_file: None,
        rate_limit: None,
        activity: None,
        alert_word_cache_manifest: None,
        alert_word_lowercase_file: None,
        alert_word_posts: false,
        draft_deletes: false,
        draft_writes: None,
        dm_pin_writes: false,
        user_topic_writes: false,
        reminder_deletes: false,
        scheduled_message_deletes: false,
        scheduled_message_reschedules: false,
        scheduled_writes: None,
        bot_storage_deletes: false,
        bot_storage_size_limit: None,
        navigation_view_posts: false,
        navigation_view_details: false,
        web_post_scheme: None,
        saved_snippet_max_content_length: None,
        session: Some(SessionConfig {
            secret_file: &sign_path,
            backends: &backends,
            cookie_name: &fixture.session_cookie,
            csrf_cookie_name: &fixture.csrf_cookie,
        }),
    };

    let mut listeners = Vec::<SocketAddr>::new();
    let mut servers = Vec::new();
    for (numeric, email) in [(false, false), (true, false), (false, true), (true, true)] {
        let app = router_with_user_reads(Path::new("../locale"), config(numeric, email))
            .await
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        listeners.push(listener.local_addr().unwrap());
        servers.push(tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap()
        }));
    }
    tokio::task::spawn_blocking(move || {
        assert_eq!(fixture.cases.len(), 68);
        for case in fixture.cases {
            let enabled = if case.email { 2 } else { 1 };
            let other = if case.email { 1 } else { 2 };
            for active in [enabled, 3] {
                let (status, data) = call(listeners[active], &case.host, &case, "GET", true);
                assert_eq!(status, case.status, "{}", case.path);
                assert_eq!(serde_json::from_str::<Value>(&data).unwrap(), case.body, "{}", case.path);
                let (head, empty) = call(listeners[active], &case.host, &case, "HEAD", true);
                assert_eq!(head, case.status);
                assert!(empty.is_empty());
            }
            for off in [0, other] {
                assert_eq!(call(listeners[off], &case.host, &case, "GET", true).0, 404);
            }
            assert!(matches!(call(listeners[enabled], &case.host, &case, "GET", false).0, 302 | 401));
        }
        eprintln!("68 Basic/session numeric and email profile cases match Django on private TCP, separately and together.");
    })
    .await
    .unwrap();
    for server in servers {
        server.abort();
    }
}

fn call(
    addr: std::net::SocketAddr,
    host: &str,
    transport: &Transport,
    method: &str,
    authenticated: bool,
) -> (u16, String) {
    use std::{
        io::{Read, Write},
        net::TcpStream,
        time::Duration,
    };
    let mut tcp = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    write!(
        tcp,
        "{method} {} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n",
        transport.path
    )
    .unwrap();
    if authenticated {
        for (k, v) in &transport.headers {
            write!(tcp, "{k}: {v}\r\n").unwrap();
        }
    }
    write!(tcp, "\r\n").unwrap();
    let mut response = String::new();
    tcp.read_to_string(&mut response).unwrap();
    let (meta, data) = response.split_once("\r\n\r\n").unwrap();
    (
        meta.split_whitespace().nth(1).unwrap().parse().unwrap(),
        data.to_owned(),
    )
}
