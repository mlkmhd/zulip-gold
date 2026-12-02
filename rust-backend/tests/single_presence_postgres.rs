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
        SelectorPolicy::from_python(fixture.decimal_digits, fixture.max_integer_digits).unwrap();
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
}
