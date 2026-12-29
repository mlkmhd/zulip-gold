#![cfg(all(feature = "http", target_os = "linux"))]

use _zulip_backend::http::channel_details::{OwnRoster, read_own_subscriptions};
use serde::Deserialize;
use serde_json::Value;
use std::{
    env, fs,
    os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt},
    path::Path,
};
use tokio_postgres::{Config, NoTls};

#[derive(Deserialize)]
struct Case {
    label: String,
    viewer: i32,
    realm: i32,
    body: Value,
    mode: String,
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL seed with synthetic accounts"]
async fn own_subscriptions_match_django() {
    let root = env::var("ZULGOLD_FIXTURE_ROOT").unwrap();
    let root = Path::new(&root).canonicalize().unwrap();
    assert!(root.starts_with("/tmp") && root != Path::new("/tmp"));
    let meta = fs::symlink_metadata(&root).unwrap();
    assert_eq!(meta.permissions().mode() & 0o777, 0o700);
    let sock = root.join("pg-sock");
    let socket = fs::symlink_metadata(sock.join(".s.PGSQL.55439")).unwrap();
    assert!(socket.file_type().is_socket());
    assert_eq!(socket.uid(), meta.uid());
    let cases: Vec<Case> = serde_json::from_reader(
        fs::File::open(root.join("own-subscriptions-reference.json")).unwrap(),
    )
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
    let safe = tx.query_one("SELECT inet_server_addr() IS NULL AND current_database() = 'zulip_test' AND current_setting('transaction_read_only') = 'on'", &[]).await.unwrap();
    assert!(safe.get::<_, bool>(0));
    for case in &cases {
        let roster = match case.mode.as_str() {
            "false" => OwnRoster::Omit,
            "true" => OwnRoster::Full,
            "partial" => OwnRoster::Partial {
                min_channel_size: 3,
            },
            _ => panic!("invalid fixture mode"),
        };
        let actual: Value = serde_json::from_str(
            &read_own_subscriptions(&tx, case.viewer, case.realm, roster)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(actual, case.body, "{}", case.label);
    }
    let test = &cases[0];
    assert_eq!(
        read_own_subscriptions(&tx, test.viewer, -1, OwnRoster::Full)
            .await
            .unwrap(),
        r#"{"subscriptions":[]}"#
    );
    tx.rollback().await.unwrap();
    drop(client);
    connected.await.unwrap().unwrap();
    verify_tcp(&root).await;
    eprintln!(
        "{} no-roster, full and partial subscription views matched Django, including the partial boundary and retained long-idle bots.",
        cases.len()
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
}

async fn verify_tcp(root: &Path) {
    use _zulip_backend::http::{SessionConfig, UserReadConfig, router_with_user_reads};
    use std::net::SocketAddr;
    let fixture: HttpFixture =
        serde_json::from_reader(fs::File::open(root.join("own-subs-http-config.json")).unwrap())
            .unwrap();
    let dsn = format!(
        "host={}/pg-sock port=55439 user=fixture dbname=zulip_test",
        root.display()
    );
    let sign_path = root.join("own-subs-fixture-signing");
    let backends = fixture.auth_backends.to_string();
    let config = |threshold| UserReadConfig {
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
        presence_rehearsal: None,
        realm_presence_rehearsal: None,
        own_subscription_threshold: threshold,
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
    for variant in [None, Some(3)] {
        let app = router_with_user_reads(Path::new("../locale"), config(variant))
            .await
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        listeners.push(listener.local_addr().unwrap());
        servers.push(tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap()
        }));
    }
    tokio::task::spawn_blocking(move || {
        assert_eq!(fixture.cases.len(), 28);
        for case in fixture.cases {
            let (status, data) = call(listeners[1], &case.host, &case, "GET", true);
            assert_eq!(status, case.status, "{}", case.path);
            assert_eq!(serde_json::from_str::<Value>(&data).unwrap(), case.body, "{}", case.path);
            let (head, empty) = call(listeners[1], &case.host, &case, "HEAD", true);
            assert_eq!(head, case.status);
            assert!(empty.is_empty());
            assert_eq!(call(listeners[0], &case.host, &case, "GET", true).0, 404);
            assert!(matches!(call(listeners[1], &case.host, &case, "GET", false).0, 302 | 401));
        }
        eprintln!("28 actual Basic/session own-subscription GET/HEAD cases match Django on private TCP, including query validation.");
    }).await.unwrap();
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
