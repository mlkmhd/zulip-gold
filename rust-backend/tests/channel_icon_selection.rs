#![cfg(all(feature = "http", target_os = "linux"))]

use _zulip_backend::http::channel_icon::{
    LocalIcons, Selection, read_authenticated_icon, read_spectator_icon,
};
use serde::Deserialize;
use std::{
    env, fs,
    os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
};
use tokio_postgres::{Config, NoTls};

#[derive(Deserialize)]
struct Case {
    label: String,
    actor: i32,
    realm: i32,
    channel: i64,
    version: Option<String>,
    status: u16,
    key: String,
    path: Option<String>,
    #[serde(default)]
    enabled: bool,
}

#[tokio::test]
#[ignore = "requires an isolated PostgreSQL fixture"]
async fn authenticated_icon_selection_matches_django() {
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
        serde_json::from_reader(fs::File::open(root.join("channel-icon-selection.json")).unwrap())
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
        .start()
        .await
        .unwrap();
    assert!(tx.query_one("SELECT inet_server_addr() IS NULL AND current_database() = 'zulip_test' AND current_setting('transaction_read_only') = 'on'", &[])
        .await.unwrap().get::<_, bool>(0));
    assert_eq!(cases.len(), 8);
    let uploads = PathBuf::from(fs::read_to_string(root.join("channel-icon-upload-root")).unwrap());
    assert!(uploads.starts_with(&root));
    let bytes = fs::read(root.join("channel-icon-reference.png")).unwrap();
    let store = LocalIcons::open(&uploads, 5 * 1024 * 1024).unwrap();
    let small_store = LocalIcons::open(&uploads, 1).unwrap();

    for case in cases {
        let selection = read_authenticated_icon(
            &tx,
            case.actor,
            case.realm,
            case.channel,
            case.version.as_deref(),
        )
        .await
        .unwrap();
        let wanted = match case.status {
            200 => Selection::Selected {
                key: case.key,
                path: case.path.unwrap(),
            },
            404 => Selection::NotFound,
            400 => Selection::InvalidChannel,
            _ => panic!("unexpected fixture status"),
        };
        assert_eq!(selection, wanted, "{}", case.label);
        if let Selection::Selected { key, .. } = wanted {
            assert_eq!(store.read(case.realm, case.channel, &key).unwrap(), bytes);
            assert!(small_store.read(case.realm, case.channel, &key).is_err());
            assert!(
                store
                    .read(case.realm, case.channel, "invalid-uuid")
                    .is_err()
            );
        }
    }
    let spectator: Vec<Case> =
        serde_json::from_reader(fs::File::open(root.join("channel-icon-spectator.json")).unwrap())
            .unwrap();
    assert_eq!(spectator.len(), 6);
    for case in spectator {
        let selection = read_spectator_icon(
            &tx,
            case.realm,
            case.channel,
            case.version.as_deref(),
            case.enabled,
        )
        .await
        .unwrap();
        let wanted = match case.status {
            200 => Selection::Selected {
                key: case.key,
                path: case.path.unwrap(),
            },
            404 => Selection::NotFound,
            400 => Selection::InvalidChannel,
            401 => Selection::AuthenticationRequired,
            _ => panic!("unexpected fixture status"),
        };
        assert_eq!(selection, wanted, "{}", case.label);
    }
    eprintln!(
        "6 spectator channel-icon selections match Django and anonymous REST stays authentication-only."
    );
    tx.rollback().await.unwrap();
    drop(client);
    connected.await.unwrap().unwrap();
    verify_tcp(&root).await;
    eprintln!("8 authenticated channel-icon selection cases match the actual Django responses.");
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
    body: String,
    label: String,
    enabled: bool,
    content_type: String,
    cache_control: Option<String>,
    vary: Option<String>,
}

async fn verify_tcp(root: &Path) {
    use _zulip_backend::http::{SessionConfig, UserReadConfig, router_with_user_reads};
    use std::net::SocketAddr;
    let fixture: HttpFixture =
        serde_json::from_reader(fs::File::open(root.join("channel-icon-http.json")).unwrap())
            .unwrap();
    let dsn = format!(
        "host={}/pg-sock port=55439 user=fixture dbname=zulip_test",
        root.display()
    );
    let sign_path = root.join("channel-icon-fixture-signing");
    let backends = fixture.auth_backends.to_string();
    let uploads = PathBuf::from(fs::read_to_string(root.join("channel-icon-upload-root")).unwrap());
    let config = |enabled: bool, spectator: bool| UserReadConfig {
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
        channel_icon_rehearsal: enabled.then(|| _zulip_backend::http::channel_icon::Rehearsal {
            local: LocalIcons::open(&uploads, 5 * 1024 * 1024).unwrap(),
            server_public_streams: spectator,
        }),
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
    for (enabled, spectator) in [(false, false), (true, true), (true, false)] {
        let app = router_with_user_reads(Path::new("../locale"), config(enabled, spectator))
            .await
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        listeners.push(listener.local_addr().unwrap());
        servers.push(tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap()
        }));
    }
    tokio::task::spawn_blocking(move || {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        assert_eq!(fixture.cases.len(), 10);
        let tokens = |v: Option<&str>| v.unwrap_or("").to_ascii_lowercase()
            .split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
            .collect::<std::collections::BTreeSet<_>>();
        for case in fixture.cases {
            let at = if case.enabled { 1 } else { 2 };
            let (status, headers, raw) = call(listeners[at], &case, "GET");
            assert_eq!(status, case.status, "{}", case.label);
            let expected = STANDARD.decode(&case.body).unwrap();
            if status == 200 || status == 404 {
                assert_eq!(raw, expected, "{}", case.label);
            } else {
                assert_eq!(serde_json::from_slice::<Value>(&raw).unwrap(), serde_json::from_slice::<Value>(&expected).unwrap(), "{}", case.label);
            }
            assert_eq!(headers.get("content-type").map(String::as_str), Some(case.content_type.as_str()), "{}", case.label);
            assert_eq!(tokens(headers.get("cache-control").map(String::as_str)), tokens(case.cache_control.as_deref()), "{}", case.label);
            assert_eq!(tokens(headers.get("vary").map(String::as_str)), tokens(case.vary.as_deref()), "{}", case.label);
            let (head, _, empty) = call(listeners[at], &case, "HEAD");
            assert_eq!(head, case.status, "{}", case.label);
            assert!(empty.is_empty());
            assert_eq!(call(listeners[0], &case, "GET").0, 404);
        }
        eprintln!("10 private authenticated and spectator icon GET/HEAD cases match Django binary bodies and headers.");
    }).await.unwrap();
    for server in servers {
        server.abort();
    }
}

fn call(
    address: std::net::SocketAddr,
    case: &Transport,
    method: &str,
) -> (u16, std::collections::BTreeMap<String, String>, Vec<u8>) {
    use std::{
        io::{Read, Write},
        net::TcpStream,
        time::Duration,
    };
    let mut conn = TcpStream::connect_timeout(&address, Duration::from_secs(3)).unwrap();
    conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    write!(
        conn,
        "{method} {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n",
        case.path, case.host
    )
    .unwrap();
    for (name, value) in &case.headers {
        write!(conn, "{name}: {value}\r\n").unwrap();
    }
    write!(conn, "\r\n").unwrap();
    let mut reply = Vec::new();
    conn.read_to_end(&mut reply).unwrap();
    let end = reply.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let header = std::str::from_utf8(&reply[..end]).unwrap();
    let mut lines = header.split("\r\n");
    let status = lines
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let headers = lines
        .filter_map(|line| line.split_once(": "))
        .map(|(key, value)| (key.to_ascii_lowercase(), value.to_owned()))
        .collect();
    (status, headers, reply[end + 4..].to_vec())
}
