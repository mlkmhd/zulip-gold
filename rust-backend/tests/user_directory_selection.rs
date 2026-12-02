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
    path::PathBuf,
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
    eprintln!(
        "7 authenticated directory selections match Django across full, partial and explicit-ID modes."
    );
}
