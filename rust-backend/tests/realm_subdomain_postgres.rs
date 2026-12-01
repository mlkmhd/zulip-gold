#![cfg(all(feature = "http", unix))]

use std::collections::HashSet;
use std::env;

use _zulip_backend::realm_subdomain::{ReservationInputs, read_availability};
use tokio_postgres::{Config, NoTls};

#[tokio::test]
#[ignore = "requires a disposable Zulip PostgreSQL fixture"]
async fn public_subdomain_availability_uses_current_database() {
    let socket = env::var("ZULGOLD_SUBDOMAIN_PG_SOCKET").unwrap();
    let database = env::var("ZULGOLD_SUBDOMAIN_PG_DATABASE").unwrap();
    let port = env::var("ZULGOLD_SUBDOMAIN_PG_PORT")
        .unwrap()
        .parse()
        .unwrap();
    assert!(socket.starts_with('/'));
    assert!(database.starts_with("restored_"));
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
    let witness = client
        .query_one("SELECT inet_server_addr()::text, current_database(), current_setting('transaction_read_only')", &[])
        .await
        .unwrap();
    assert!(witness.get::<_, Option<String>>(0).is_none());
    assert_eq!(witness.get::<_, String>(1), database);
    assert_eq!(witness.get::<_, String>(2), "on");

    let zulip_names = HashSet::from(["stream".to_owned()]);
    let generic_names = HashSet::from(["zulip".to_owned()]);
    let mut inputs = ReservationInputs {
        root_landing_page: false,
        social_auth_name: Some("current-auth"),
        self_hosting_management_name: Some("current-hosting"),
        corporate: false,
        zulip_names: &zulip_names,
        generic_names: &generic_names,
    };
    let read = |name, allow| read_availability(&client, name, allow, &inputs);
    for (name, allow, expected) in [
        ("", false, "available"),
        ("zulip", true, "unavailable"),
        ("zulgold-free-name", false, "available"),
        ("ab", false, "too short"),
        ("Ab", false, "bad character"),
        ("-synthetic", false, "extremal dash"),
        ("current-auth", false, "reserved"),
        ("current-hosting", false, "reserved"),
        ("stream", false, "reserved"),
        ("streams", false, "reserved"),
        ("streams", true, "available"),
        ("my-kandra-team", false, "available"),
    ] {
        assert_eq!(
            read(name, allow).await.unwrap().as_str(),
            expected,
            "{name}"
        );
    }
    inputs.root_landing_page = true;
    inputs.corporate = true;
    for (name, expected) in [("", "unavailable"), ("my-kandra-team", "reserved")] {
        assert_eq!(
            read_availability(&client, name, false, &inputs)
                .await
                .unwrap()
                .as_str(),
            expected,
            "{name}",
        );
    }

    drop(client);
    driver.await.unwrap().unwrap();
}
