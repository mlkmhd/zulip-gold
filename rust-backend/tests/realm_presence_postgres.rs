#![cfg(all(feature = "http", target_os = "linux"))]

use _zulip_backend::http::realm_presence::{ReadOutcome, Timing, read};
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
    sampled_at_us: i64,
    server_timestamp: f64,
    offset_seconds: i64,
    cases: Vec<Case>,
}
#[derive(Deserialize)]
struct Case {
    label: String,
    viewer: i32,
    realm: i32,
    limits: bool,
    expected: Value,
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL seed with synthetic accounts"]
async fn legacy_realm_presence_matches_django() {
    let root = env::var("ZULGOLD_FIXTURE_ROOT").unwrap();
    let root = Path::new(&root).canonicalize().unwrap();
    assert!(root.starts_with("/tmp") && root != Path::new("/tmp"));
    let meta = fs::symlink_metadata(&root).unwrap();
    assert_eq!(meta.permissions().mode() & 0o777, 0o700);
    let sock = root.join("pg-sock");
    let socket = fs::symlink_metadata(sock.join(".s.PGSQL.55439")).unwrap();
    assert!(socket.file_type().is_socket());
    assert_eq!(socket.uid(), meta.uid());
    let fixture: Fixture = serde_json::from_reader(
        fs::File::open(root.join("realm-presence-reference.json")).unwrap(),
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
    let timing = Timing {
        sampled_at_us: fixture.sampled_at_us,
        server_timestamp: fixture.server_timestamp,
        offset_seconds: fixture.offset_seconds,
    };
    for case in &fixture.cases {
        let ReadOutcome::Present(body) = read(&tx, case.viewer, case.realm, case.limits, &timing)
            .await
            .unwrap()
        else {
            panic!("no payload for {}", case.label);
        };
        assert_eq!(
            serde_json::to_value(body).unwrap(),
            case.expected,
            "{}",
            case.label
        );
    }
    let test = &fixture.cases[0];
    assert!(matches!(
        read(&tx, test.viewer, -1, true, &timing).await.unwrap(),
        ReadOutcome::UnknownViewer
    ));
    tx.rollback().await.unwrap();
    drop(client);
    connected.await.unwrap().unwrap();
    eprintln!(
        "{} legacy realm batches matched Django; history, guest filtering and tenant boundaries checked.",
        fixture.cases.len()
    );
}
