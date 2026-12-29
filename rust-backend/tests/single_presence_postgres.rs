#![cfg(all(feature = "http", target_os = "linux"))]

use _zulip_backend::http::single_presence::{
    PathSelector, ReadOutcome, SelectedUser, SelectorPolicy, Timing, project, read,
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    env, fs,
    os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt},
    path::Path,
};
use tokio_postgres::{Config, NoTls};

#[derive(Deserialize)]
struct Fixture {
    now: i64,
    server_timestamp: f64,
    threshold: i64,
    cases: Vec<Case>,
    selector_cases: Vec<SelectorCase>,
    decimal_digits: std::collections::BTreeMap<char, u8>,
    max_integer_digits: usize,
    external_host: String,
    session_cookie: String,
    csrf_cookie: String,
    auth_backends: Value,
}

#[derive(Deserialize)]
struct SelectorCase {
    selector: String,
    expected: Value,
}

#[derive(Deserialize)]
struct Case {
    label: String,
    viewer: i32,
    realm: i32,
    id: Option<i32>,
    email: Option<String>,
    group_limits: bool,
    outcome: String,
    expected: Value,
    host: String,
    transports: Vec<Transport>,
}

#[derive(Deserialize)]
struct Transport {
    path: String,
    headers: std::collections::BTreeMap<String, String>,
    status: u16,
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL seed with synthetic accounts"]
async fn single_presence_matches_django() {
    let root = env::var("ZULGOLD_FIXTURE_ROOT").unwrap();
    let root = Path::new(&root).canonicalize().unwrap();
    assert!(root.starts_with("/tmp") && root != Path::new("/tmp"));
    let root_meta = fs::symlink_metadata(&root).unwrap();
    assert_eq!(root_meta.permissions().mode() & 0o777, 0o700);
    let sock = root.join("pg-sock");
    let socket = fs::symlink_metadata(sock.join(".s.PGSQL.55439")).unwrap();
    assert!(socket.file_type().is_socket());
    assert_eq!(socket.uid(), root_meta.uid());
    let fixture: Fixture =
        serde_json::from_reader(fs::File::open(root.join("presence-reference.json")).unwrap())
            .unwrap();
    let policy =
        SelectorPolicy::from_python(fixture.decimal_digits.clone(), fixture.max_integer_digits)
            .unwrap();
    for case in &fixture.selector_cases {
        let observed = match policy.classify(&case.selector) {
            PathSelector::Selected(SelectedUser::Id(id)) => serde_json::json!({"id": id}),
            PathSelector::Selected(SelectedUser::VisibleEmail(email)) => {
                serde_json::json!({"email": email})
            }
            PathSelector::OutOfRangeId => serde_json::json!({"out_of_range": true}),
        };
        assert_eq!(observed, case.expected, "{}", case.selector.escape_debug());
    }
    eprintln!(
        "{} path selectors matched the exact Python runtime.",
        fixture.selector_cases.len()
    );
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
    let safe = tx.query_one("SELECT inet_server_addr() IS NULL AND current_database() = 'zulip_test' AND current_setting('transaction_read_only') = 'on'", &[]).await.unwrap();
    assert!(safe.get::<_, bool>(0));
    let timing = Timing {
        offset_seconds: 70,
        offline_threshold_seconds: fixture.threshold,
        checked_at_seconds: fixture.now,
        server_timestamp: fixture.server_timestamp,
    };
    for case in &fixture.cases {
        let selector = match (case.id, case.email.as_deref()) {
            (Some(id), None) => SelectedUser::Id(id),
            (None, Some(email)) => SelectedUser::VisibleEmail(email),
            _ => panic!("invalid synthetic case"),
        };
        let observed = match read(&tx, case.viewer, case.realm, selector, case.group_limits)
            .await
            .unwrap()
        {
            ReadOutcome::Unknown => "unknown",
            ReadOutcome::Bot => "bot",
            ReadOutcome::Restricted => "restricted",
            ReadOutcome::NoPresence => "no_presence",
            ReadOutcome::Unsupported => "unsupported",
            ReadOutcome::Present(row) => {
                let mut expected = case.expected.clone();
                expected.as_object_mut().unwrap().remove("result");
                expected.as_object_mut().unwrap().remove("msg");
                let actual = serde_json::to_value(project(&row, &timing).unwrap()).unwrap();
                assert_eq!(actual, expected, "{}", case.label);
                "present"
            }
        };
        assert_eq!(observed, case.outcome, "{}", case.label);
    }
    tx.rollback().await.unwrap();
    drop(client);
    connected.await.unwrap().unwrap();
    eprintln!(
        "{} PostgreSQL target/read outcomes match actual Django responses.",
        fixture.cases.len()
    );
    verify_tcp(&root, fixture).await;
}

async fn verify_tcp(root: &Path, fixture: Fixture) {
    use _zulip_backend::http::{
        SessionConfig, UserReadConfig, router_with_user_reads, single_presence::PresenceRehearsal,
    };
    use std::{
        net::SocketAddr,
        time::{Duration, SystemTime},
    };
    fn fixture_clock() -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs_f64(1796198400.25)
    }
    assert_eq!(
        fixture_clock()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_secs_f64(),
        fixture.server_timestamp
    );
    let dsn = format!(
        "host={}/pg-sock port=55439 user=fixture dbname=zulip_test",
        root.display()
    );
    let sign_path = root.join("presence-fixture-signing");
    let backends = fixture.auth_backends.to_string();
    let config = |presence| UserReadConfig {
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
        directory_rehearsal: None,
        channel_icon_rehearsal: None,
        presence_rehearsal: presence,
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

    let settings = |group_limits| PresenceRehearsal {
        selectors: SelectorPolicy::from_python(
            fixture.decimal_digits.clone(),
            fixture.max_integer_digits,
        )
        .unwrap(),
        group_limits,
        offset_seconds: 70,
        offline_threshold_seconds: fixture.threshold,
        clock: fixture_clock,
    };
    let mut listeners = Vec::<SocketAddr>::new();
    let mut servers = Vec::new();
    for variant in [None, Some(settings(false)), Some(settings(true))] {
        let app = router_with_user_reads(Path::new("../locale"), config(variant))
            .await
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        listeners.push(listener.local_addr().unwrap());
        servers.push(tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap()
        }));
    }
    let binary_root = root.to_path_buf();
    tokio::task::spawn_blocking(move || {
        verify_binary(&binary_root, &fixture);
        for case in fixture.cases {
            let addr = listeners[usize::from(case.group_limits) + 1];
            for transport in case.transports {
                let (status, body) = call(addr, &case.host, &transport, "GET", true);
                assert_eq!(status, transport.status, "{}: {}", case.label, body);
                assert_eq!(serde_json::from_str::<Value>(&body).unwrap(), case.expected, "{}", case.label);
                let (status, body) = call(addr, &case.host, &transport, "HEAD", true);
                assert_eq!(status, transport.status);
                assert!(body.is_empty());
                assert_eq!(call(listeners[0], &case.host, &transport, "GET", true).0, 404);
                assert!(matches!(call(addr, &case.host, &transport, "GET", false).0, 302 | 401));
            }
        }
        eprintln!("20 Basic/session GET and HEAD matched Django over private TCP, with disabled and anonymous behavior checked.");
    }).await.unwrap();
    for task in servers {
        task.abort();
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

fn verify_binary(root: &Path, fixture: &Fixture) {
    use std::{
        io::{BufRead, BufReader},
        net::SocketAddr,
        process::{Child, Command, Stdio},
        time::{SystemTime, UNIX_EPOCH},
    };
    struct Process(Child);
    impl Drop for Process {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    fn start(mut cmd: Command) -> (Process, SocketAddr) {
        let mut proc = Process(cmd.stderr(Stdio::piped()).spawn().unwrap());
        let mut reader = BufReader::new(proc.0.stderr.take().unwrap());
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let addr = line
            .strip_prefix("Zulip HTTP listening on ")
            .expect("binary did not bind")
            .trim()
            .parse()
            .unwrap();
        proc.0.stderr = Some(reader.into_inner());
        (proc, addr)
    }
    let redis = root.join("profile-redis.sock");
    assert!(
        fs::symlink_metadata(&redis)
            .unwrap()
            .file_type()
            .is_socket()
    );
    let command = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_zulip-http"));
        cmd.env_clear()
            .env(
                "ZULIP_RUST_DATABASE_URL",
                format!(
                    "host={}/pg-sock port=55439 user=fixture dbname=zulip_test",
                    root.display()
                ),
            )
            .env("ZULIP_RUST_EXTERNAL_HOST", &fixture.external_host)
            .env(
                "ZULIP_RUST_DJANGO_AUTH_BACKENDS",
                fixture.auth_backends.to_string(),
            )
            .env(
                "ZULIP_RUST_DJANGO_SECRET_KEY_FILE",
                root.join("presence-fixture-signing"),
            )
            .env("ZULIP_RUST_SESSION_COOKIE_NAME", &fixture.session_cookie)
            .env("ZULIP_RUST_CSRF_COOKIE_NAME", &fixture.csrf_cookie)
            .env(
                "ZULIP_RUST_REDIS_URL",
                format!("redis+unix://{}", redis.display()),
            )
            .env("ZULIP_RUST_RATE_LIMIT_RULES", "[[60,200]]")
            .env("ZULIP_RUST_REDIS_KEY_PREFIX", "fixture-presence-binary:")
            .env("ZULIP_LOCALE_DIR", "../locale")
            .arg("127.0.0.1:0");
        cmd
    };

    let (off, off_addr) = start(command());
    let sample = &fixture.cases[0];
    assert_eq!(
        call(off_addr, &sample.host, &sample.transports[0], "GET", true).0,
        404
    );
    drop(off);
    let mut bad = command();
    bad.env(
        "ZULIP_RUST_SINGLE_PRESENCE_CONFIG",
        root.join("not-present.json"),
    );
    let rejected = bad.output().unwrap();
    assert!(!rejected.status.success());
    assert!(
        String::from_utf8_lossy(&rejected.stderr)
            .contains("Single-presence pilot settings could not be loaded")
    );

    for group_limits in [true, false] {
        let file = root.join(if group_limits {
            "profile-presence-limited.json"
        } else {
            "profile-presence-unlimited.json"
        });
        fs::write(
            &file,
            serde_json::to_vec(&serde_json::json!({
                "format": 1,
                "decimal_digits": fixture.decimal_digits,
                "max_integer_digits": fixture.max_integer_digits,
                "group_limits": group_limits,
                "offset_seconds": 70,
                "offline_threshold_seconds": fixture.threshold
            }))
            .unwrap(),
        )
        .unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        let mut on = command();
        on.env("ZULIP_RUST_SINGLE_PRESENCE_CONFIG", &file);
        let (_child, addr) = start(on);
        for case in fixture
            .cases
            .iter()
            .filter(|case| case.group_limits == group_limits)
        {
            for transport in &case.transports {
                let (status, body) = call(addr, &case.host, transport, "GET", true);
                assert_eq!(status, transport.status, "{}", case.label);
                let mut actual: Value = serde_json::from_str(&body).unwrap();
                let mut expected = case.expected.clone();
                if status == 200 {
                    let server = actual
                        .as_object_mut()
                        .unwrap()
                        .remove("server_timestamp")
                        .unwrap()
                        .as_f64()
                        .unwrap();
                    let now = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap()
                        .as_secs_f64();
                    assert!((now - server).abs() <= 5.0);
                    expected.as_object_mut().unwrap().remove("server_timestamp");
                    let ref_presence = &mut expected["presence"];
                    let timestamp = ref_presence["website"]["timestamp"].as_i64().unwrap();
                    let predicted = if server as i64 - timestamp > fixture.threshold {
                        serde_json::json!("offline")
                    } else {
                        ref_presence["website"]["status"].clone()
                    };
                    ref_presence["aggregated"]["status"] = predicted;
                }
                assert_eq!(actual, expected, "{}", case.label);
                let (head, empty) = call(addr, &case.host, transport, "HEAD", true);
                assert_eq!(head, transport.status, "{}", case.label);
                assert!(empty.is_empty());
            }
        }
    }
    eprintln!(
        "Normal binary default off; explicit config serves both presence HTTP variants with real clock and both visibility flag values."
    );
}
