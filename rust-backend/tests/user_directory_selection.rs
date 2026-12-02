#![cfg(all(feature = "http", target_os = "linux"))]

use _zulip_backend::http::user_directory::{authenticated_ids, spectator_ids};
use serde::Deserialize;
use std::{
    env, fs,
    os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt},
    path::PathBuf,
};
use tokio_postgres::{Config, NoTls};

#[derive(Deserialize)]
struct Case {
    label: String,
    actor: i32,
    realm: i32,
    partial: bool,
    selector: Option<Vec<i32>>,
    expected: Vec<i32>,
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
        .start()
        .await
        .unwrap();
    assert!(tx.query_one("SELECT inet_server_addr() IS NULL AND current_database() = 'zulip_test' AND current_setting('transaction_read_only') = 'on'", &[])
        .await.unwrap().get::<_, bool>(0));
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
    tx.rollback().await.unwrap();
    drop(client);
    connected.await.unwrap().unwrap();
    eprintln!(
        "7 authenticated directory selections match Django across full, partial and explicit-ID modes."
    );
}
