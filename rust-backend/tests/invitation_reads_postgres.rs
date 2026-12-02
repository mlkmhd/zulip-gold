#![cfg(all(feature = "http", unix))]

use std::{env, fs};

use _zulip_backend::http::invitation_reads::{InvitationRead, read};
use serde::Deserialize;
use tokio_postgres::{Config, NoTls};

#[derive(Deserialize)]
struct Case {
    viewer_id: i32,
    realm_id: i32,
    realm_url: String,
    status: u16,
    payload: serde_json::Value,
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL fixture and Django invitation references"]
async fn invitation_lists_enforce_the_current_realm_and_role() {
    let socket = env::var("ZULGOLD_SUBDOMAIN_PG_SOCKET").unwrap();
    let database = env::var("ZULGOLD_SUBDOMAIN_PG_DATABASE").unwrap();
    let port = env::var("ZULGOLD_SUBDOMAIN_PG_PORT")
        .unwrap()
        .parse()
        .unwrap();
    let file = env::var("ZULGOLD_INVITATIONS_REFERENCE").unwrap();
    assert!(socket.starts_with('/'));
    assert_eq!(database, "restored_current");
    let (client, connection) = Config::new()
        .host_path(socket)
        .port(port)
        .dbname(&database)
        .user("fixture")
        .connect(NoTls)
        .await
        .unwrap();
    let driver = tokio::spawn(connection);
    client
        .batch_execute("SET default_transaction_read_only = on")
        .await
        .unwrap();
    let proof = client
        .query_one(
            "SELECT inet_server_addr()::text, current_database(), current_setting('transaction_read_only')",
            &[],
        )
        .await
        .unwrap();
    assert!(proof.get::<_, Option<String>>(0).is_none());
    assert_eq!(proof.get::<_, String>(1), database);
    assert_eq!(proof.get::<_, String>(2), "on");
    let cases: Vec<Case> = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
    assert_eq!(cases.len(), 6);

    for case in cases {
        let actual = read(&client, case.viewer_id, case.realm_id, &case.realm_url)
            .await
            .unwrap();
        match (case.status, actual) {
            (200, InvitationRead::Allowed(entries)) => {
                let actual = serde_json::to_value(entries).unwrap();
                // The baseline groups email invitations before reusable links.
                // Neither queryset defines within-group ordering.
                let map = |data: &serde_json::Value| {
                    let mut rows = data.as_array().unwrap().clone();
                    rows.sort_by_key(|row| {
                        (
                            row["is_multiuse"].as_bool().unwrap(),
                            row["id"].as_i64().unwrap(),
                        )
                    });
                    rows
                };
                assert!(
                    map(&actual) == map(&case.payload["invites"]),
                    "invitation content differs"
                );
            }
            (400, InvitationRead::Guest) => {
                assert_eq!(case.payload["msg"], "Not allowed for guest users");
            }
            (400, InvitationRead::Bot) => {
                assert_eq!(
                    case.payload["msg"],
                    "This endpoint does not accept bot requests."
                );
            }
            _ => panic!(
                "unexpected operation result for fixture viewer {}",
                case.viewer_id
            ),
        }
        let wrong_realm = read(&client, case.viewer_id, 0, &case.realm_url)
            .await
            .unwrap();
        assert!(wrong_realm == InvitationRead::MissingActor);
    }
    drop(client);
    driver.await.unwrap().unwrap();
}
