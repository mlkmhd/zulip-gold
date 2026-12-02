#![cfg(all(feature = "http", target_os = "linux"))]

use _zulip_backend::http::channel_icon::{
    LocalIcons, Selection, read_authenticated_icon, read_spectator_icon,
};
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
    eprintln!("8 authenticated channel-icon selection cases match the actual Django responses.");
}
