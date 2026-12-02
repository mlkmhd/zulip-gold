#![cfg(all(feature = "http", target_os = "linux"))]

use _zulip_backend::http::peer_profile_card::{ProfileCard, success_body};
use serde::Deserialize;
use serde_json::Value;
use std::{env, fs, os::unix::fs::PermissionsExt, path::PathBuf};

#[derive(Deserialize)]
struct Case {
    label: String,
    facts: ProfileCard,
    expected: Value,
}

#[test]
#[ignore = "requires a disposable Django profile fixture"]
fn peer_cards_match_django() {
    let root = PathBuf::from(env::var_os("ZULGOLD_FIXTURE_ROOT").unwrap())
        .canonicalize()
        .unwrap();
    let tmp = env::temp_dir().canonicalize().unwrap();
    assert!(root.starts_with(&tmp) && root != tmp);
    assert_eq!(
        fs::metadata(&root).unwrap().permissions().mode() & 0o777,
        0o700
    );
    let cases: Vec<Case> =
        serde_json::from_reader(fs::File::open(root.join("peer-profile-card.json")).unwrap())
            .unwrap();
    assert_eq!(cases.len(), 8);
    for Case {
        label,
        facts,
        expected,
    } in cases
    {
        let wire = success_body(&facts).unwrap();
        assert_eq!(wire.last(), Some(&b'\n'));
        let actual: Value = serde_json::from_slice(&wire).unwrap();
        assert_eq!(actual, expected, "{label}");
        assert!(actual["user"].get("max_message_id").is_none());
    }
    eprintln!("8 authorized peer card projections match actual synthetic Django HTTP responses.");
}

#[derive(Deserialize)]
struct DbCase {
    label: String,
    actor: i32,
    realm: i32,
    target: i32,
    include_fields: bool,
    client_gravatar: bool,
    expected: Value,
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL seed with synthetic accounts"]
async fn authorized_database_snapshots_match_django() {
    use _zulip_backend::http::{
        own_profile_presentation::TimezoneAliases,
        peer_profile_card::{AvatarResult, CardSelection, read_authorized_snapshot},
    };
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    use tokio_postgres::{Config, NoTls};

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

    let cases: Vec<DbCase> =
        serde_json::from_reader(fs::File::open(root.join("peer-profile-db.json")).unwrap())
            .unwrap();
    assert_eq!(cases.len(), 5);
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
    let aliases =
        TimezoneAliases::parse(&fs::read_to_string(root.join("peer-tzdata.zi")).unwrap()).unwrap();
    for case in &cases {
        let card = read_authorized_snapshot(
            &tx,
            CardSelection {
                actor: case.actor,
                realm: case.realm,
                target: case.target,
                include_fields: case.include_fields,
                client_gravatar: case.client_gravatar,
            },
            &aliases,
            |snapshot| {
                assert_eq!((snapshot.id, snapshot.realm), (case.target, case.realm));
                assert_eq!(
                    snapshot.source,
                    case.expected["user"]["avatar_source"].as_str().unwrap()
                );
                assert_eq!(
                    i64::from(snapshot.version),
                    case.expected["user"]["avatar_version"].as_i64().unwrap()
                );
                if case.label.contains("hidden") {
                    assert!(!snapshot.may_use_client_gravatar);
                }
                Some(match case.expected["user"]["avatar_url"].as_str() {
                    Some(url) => AvatarResult::ServerUrl(url.to_owned()),
                    None => AvatarResult::ClientGravatar,
                })
            },
            |_| false,
        )
        .await
        .unwrap()
        .unwrap();
        let actual: Value = serde_json::from_slice(&success_body(&card).unwrap()).unwrap();
        assert_eq!(actual, case.expected, "{}", case.label);
    }
    let case = &cases[0];
    assert!(
        read_authorized_snapshot(
            &tx,
            CardSelection {
                actor: case.actor,
                realm: -1,
                target: case.target,
                include_fields: true,
                client_gravatar: true,
            },
            &aliases,
            |_| unreachable!(),
            |_| unreachable!()
        )
        .await
        .unwrap()
        .is_none()
    );
    tx.rollback().await.unwrap();
    drop(client);
    connected.await.unwrap().unwrap();
    eprintln!(
        "5 database-backed card projections match Django; the avatar provider was fixture-driven."
    );
}
