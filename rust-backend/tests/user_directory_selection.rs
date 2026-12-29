#![cfg(all(feature = "http", target_os = "linux"))]

use _zulip_backend::http::{
    own_profile::ProfileReadRehearsal,
    user_directory::{
        DirectorySelection, UserIdsError, authenticated_ids, parse_user_ids, read_directory,
        spectator_ids,
    },
};
use serde::Deserialize;
use std::{
    env, fs,
    os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
};
use tokio_postgres::{Config, IsolationLevel, NoTls};

#[derive(Deserialize)]
struct Case {
    label: String,
    actor: i32,
    realm: i32,
    partial: bool,
    selector: Option<Vec<i32>>,
    expected: Vec<i32>,
    cards: serde_json::Value,
}

#[tokio::test]
#[ignore = "requires an isolated PostgreSQL fixture"]
async fn authenticated_directory_matches_django() {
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
    let cases: Vec<Case> =
        serde_json::from_reader(fs::File::open(root.join("directory-selection.json")).unwrap())
            .unwrap();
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
        .isolation_level(IsolationLevel::RepeatableRead)
        .start()
        .await
        .unwrap();
    assert!(tx.query_one("SELECT inet_server_addr() IS NULL AND current_database() = 'zulip_test' AND current_setting('transaction_read_only') = 'on' AND current_setting('transaction_isolation') = 'repeatable read'", &[])
        .await.unwrap().get::<_, bool>(0));
    let policy =
        ProfileReadRehearsal::from_pilot_directory(&root.join("directory-avatar-policy")).unwrap();
    assert_eq!(cases.len(), 7);
    for case in &cases {
        let ids = authenticated_ids(
            &tx,
            case.actor,
            case.realm,
            case.selector.as_deref(),
            case.partial,
        )
        .await
        .unwrap();
        assert_eq!(ids, case.expected, "{}", case.label);
        let cards = read_directory(
            &tx,
            DirectorySelection {
                actor: Some(case.actor),
                realm: case.realm,
                ids: case.selector.as_deref(),
                partial: case.partial,
                server_public_streams: true,
                include_fields: true,
                client_gravatar: false,
            },
            &policy,
        )
        .await
        .unwrap();
        assert_eq!(
            serde_json::to_value(cards).unwrap(),
            case.cards,
            "{}",
            case.label
        );
    }
    assert!(
        authenticated_ids(&tx, cases[0].actor, -1, None, false)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        authenticated_ids(&tx, -1, cases[0].realm, None, false)
            .await
            .unwrap()
            .is_empty()
    );
    #[derive(Deserialize)]
    struct SpectatorCase {
        label: String,
        realm: i32,
        public_enabled: bool,
        partial: bool,
        selector: Option<Vec<i32>>,
        expected: Option<Vec<i32>>,
        cards: serde_json::Value,
    }
    let spectators: Vec<SpectatorCase> =
        serde_json::from_reader(fs::File::open(root.join("directory-spectator.json")).unwrap())
            .unwrap();
    assert_eq!(spectators.len(), 6);
    for case in spectators {
        let ids = spectator_ids(
            &tx,
            case.realm,
            case.selector.as_deref(),
            case.partial,
            case.public_enabled,
        )
        .await
        .unwrap();
        assert_eq!(ids, case.expected, "{}", case.label);
        let cards = read_directory(
            &tx,
            DirectorySelection {
                actor: None,
                realm: case.realm,
                ids: case.selector.as_deref(),
                partial: case.partial,
                server_public_streams: case.public_enabled,
                include_fields: true,
                client_gravatar: false,
            },
            &policy,
        )
        .await
        .unwrap();
        assert_eq!(
            serde_json::to_value(cards).unwrap(),
            case.cards,
            "{}",
            case.label
        );
    }
    assert!(
        spectator_ids(&tx, -1, None, false, true)
            .await
            .unwrap()
            .is_none()
    );
    eprintln!(
        "6 synthetic spectator directory selections match Django and anonymous API authentication is unchanged."
    );
    eprintln!(
        "13 directory card sets match Django, with authenticated fields and spectator redaction."
    );
    #[derive(Deserialize)]
    struct OptionCase {
        case: usize,
        actor: i32,
        realm: i32,
        query: Option<String>,
        expected: serde_json::Value,
    }
    let option_cases: Vec<OptionCase> =
        serde_json::from_reader(fs::File::open(root.join("directory-option-cases.json")).unwrap())
            .unwrap();
    assert_eq!(option_cases.len(), 10);
    for case in option_cases {
        let actual = match parse_user_ids(case.query.as_deref()) {
            Ok(ids) => serde_json::to_value(
                authenticated_ids(&tx, case.actor, case.realm, ids.as_deref(), false)
                    .await
                    .unwrap(),
            )
            .unwrap(),
            Err(UserIdsError::InvalidJson) => serde_json::json!("user_ids is not valid JSON"),
            Err(UserIdsError::ExpectedList) => serde_json::json!("user_ids is not a list"),
            Err(UserIdsError::ExpectedInteger(index)) => {
                serde_json::json!(format!("user_ids[{index}] is not an integer"))
            }
        };
        assert_eq!(
            actual, case.expected,
            "directory user_ids option {}",
            case.case
        );
    }
    eprintln!("10 directory user_ids selections and typed errors match actual Django.");
    tx.rollback().await.unwrap();
    let shared = read_directory(
        &client,
        DirectorySelection {
            actor: Some(cases[0].actor),
            realm: cases[0].realm,
            ids: None,
            partial: false,
            server_public_streams: false,
            include_fields: true,
            client_gravatar: false,
        },
        &policy,
    )
    .await
    .unwrap();
    assert_eq!(serde_json::to_value(shared).unwrap(), cases[0].cards);
    eprintln!("Directory snapshot also matches Django on the shared client without a transaction.");
    drop(client);
    connected.await.unwrap().unwrap();
    verify_tcp(&root).await;
    eprintln!(
        "7 authenticated directory selections match Django across full, partial and explicit-ID modes."
    );
}

use serde_json::Value;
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
    partial: bool,
    public: bool,
}

async fn verify_tcp(root: &Path) {
    use _zulip_backend::http::{SessionConfig, UserReadConfig, router_with_user_reads};
    use std::net::SocketAddr;
    let fixture: HttpFixture =
        serde_json::from_reader(fs::File::open(root.join("directory-http.json")).unwrap()).unwrap();
    let dsn = format!(
        "host={}/pg-sock port=55439 user=fixture dbname=zulip_test",
        root.display()
    );
    let sign_path = root.join("directory-fixture-signing");
    let backends = fixture.auth_backends.to_string();
    let config = |enabled: bool, partial: bool, public: bool| UserReadConfig {
        database: &dsn,
        native_events_secret: None,
        ldap_policy: None,
        native_missed_email: false,
        native_web_package: None,
        native_signup: false,
        external_host: &fixture.external_host,
        emoji_url_base: None,
        own_profile_rehearsal: None,
        peer_profile_rehearsal: None,
        peer_email_rehearsal: None,
        directory_rehearsal: enabled.then(|| _zulip_backend::http::user_directory::Rehearsal {
            partial,
            server_public_streams: public,
            presentation:
                _zulip_backend::http::own_profile::ProfileReadRehearsal::from_pilot_directory(
                    &root.join("directory-avatar-policy"),
                )
                .unwrap(),
        }),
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
    for (enabled, partial, public) in [
        (false, false, false),
        (true, false, true),
        (true, true, true),
        (true, false, false),
    ] {
        let app = router_with_user_reads(Path::new("../locale"), config(enabled, partial, public))
            .await
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        listeners.push(listener.local_addr().unwrap());
        servers.push(tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap()
        }));
    }
    tokio::task::spawn_blocking(move || {
        assert_eq!(fixture.cases.len(), 17);
        let canonical = |mut value: Value| {
            if let Some(cards) = value.get_mut("members").and_then(Value::as_array_mut) {
                cards.sort_by_key(|card| card["user_id"].as_i64().unwrap());
            }
            value
        };
        for case in fixture.cases {
            let at = if !case.public {
                3
            } else if case.partial {
                2
            } else {
                1
            };
            assert_eq!(call(listeners[0], &case.host, &case, "GET", true).0, 404);
            let (status, data) = call(listeners[at], &case.host, &case, "GET", true);
            assert_eq!(status, case.status, "{}", case.path);
            assert_eq!(
                canonical(serde_json::from_str::<Value>(&data).unwrap()),
                canonical(case.body.clone()),
                "{}",
                case.path
            );
            let (head, empty) = call(listeners[at], &case.host, &case, "HEAD", true);
            assert_eq!(head, case.status);
            assert!(empty.is_empty());
            if case.path.starts_with("/api/v1/") {
                assert_eq!(call(listeners[at], &case.host, &case, "GET", false).0, 401);
            }
        }
        eprintln!(
            "17 private authenticated or spectator GET/HEAD directory responses match Django."
        );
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
