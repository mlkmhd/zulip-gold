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
        external_host: &fixture.external_host,
        emoji_url_base: None,
        own_profile_rehearsal: None,
        presence_rehearsal: presence,
        user_group_read_pilot: false,
        user_group_detail_read_pilot: false,
        user_group_membership_read_pilot: false,
        channel_id_read_pilot: false,
        user_status_read_pilot: false,
        subscription_status_read_pilot: false,
        subscribed_channels_read_pilot: false,
        channel_members_read_pilot: false,
        channel_details_read_pilot: false,
        channel_list_read_pilot: false,
        read_receipts_read_pilot: false,
        export_consents_read_pilot: false,
        channel_topics_lowercase_file: None,
        rate_limit: None,
        activity: None,
        alert_word_cache_manifest: None,
        alert_word_lowercase_file: None,
        alert_word_posts: false,
        draft_deletes: false,
        draft_writes: None,
        reminder_deletes: false,
        scheduled_message_deletes: false,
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
    tokio::task::spawn_blocking(move || {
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
