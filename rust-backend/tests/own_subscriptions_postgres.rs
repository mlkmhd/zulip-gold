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
    eprintln!(
        "{} no-roster, full and partial subscription views matched Django, including the partial boundary and retained long-idle bots.",
        cases.len()
    );
}
