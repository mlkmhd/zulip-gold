#![cfg(all(feature = "http", unix))]

use std::{env, fs};

use _zulip_backend::http::public_settings::{
    BrandingPolicy, BrandingRead, LoginFlags, LoginPolicy, ProviderAdvertisement, ProviderEntry,
    ResolvedLogin, external_provider_advertisements, read_login_flags, read_public_branding,
};
use serde::Deserialize;
use tokio_postgres::{Config, NoTls};

#[derive(Deserialize)]
struct Case {
    subdomain: String,
    policy: LoginPolicy,
    status: u16,
    error: Option<String>,
    flags: Option<LoginFlags>,
}

#[tokio::test]
#[ignore = "requires a disposable project database and Django HTTP references"]
async fn public_login_flags_follow_current_realm_policy() {
    let socket = env::var("ZULGOLD_SUBDOMAIN_PG_SOCKET").unwrap();
    let database = env::var("ZULGOLD_SUBDOMAIN_PG_DATABASE").unwrap();
    let port = env::var("ZULGOLD_SUBDOMAIN_PG_PORT")
        .unwrap()
        .parse()
        .unwrap();
    let file = env::var("ZULGOLD_PUBLIC_SETTINGS_REFERENCE").unwrap();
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
    assert_eq!(cases.len(), 7);

    for case in cases {
        let expected = match (case.status, case.error.as_deref(), case.flags) {
            (200, None, Some(flags)) => ResolvedLogin::Available(flags),
            (400, Some("Invalid subdomain"), None) => ResolvedLogin::InvalidSubdomain,
            (400, Some("Subdomain required"), None) => ResolvedLogin::SubdomainRequired,
            other => panic!(
                "unexpected Django response for {}: {other:?}",
                case.subdomain
            ),
        };
        let actual = read_login_flags(&client, &case.subdomain, &case.policy)
            .await
            .unwrap();
        assert_eq!(actual, expected, "realm {:?}", case.subdomain);
    }
    drop(client);
    driver.await.unwrap().unwrap();
}

#[derive(Deserialize)]
struct BrandingCase {
    realm_id: Option<i32>,
    policy: BrandingPolicy,
    outcome: BrandingRead,
}

#[tokio::test]
#[ignore = "requires a disposable project database and Django HTTP references"]
async fn public_branding_follows_current_realm_rows() {
    let socket = env::var("ZULGOLD_SUBDOMAIN_PG_SOCKET").unwrap();
    let database = env::var("ZULGOLD_SUBDOMAIN_PG_DATABASE").unwrap();
    let port = env::var("ZULGOLD_SUBDOMAIN_PG_PORT")
        .unwrap()
        .parse()
        .unwrap();
    let file = env::var("ZULGOLD_PUBLIC_BRANDING_REFERENCE").unwrap();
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
    let cases: Vec<BrandingCase> = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
    assert_eq!(cases.len(), 3);
    for case in cases {
        let actual = read_public_branding(&client, case.realm_id, &case.policy)
            .await
            .unwrap();
        assert_eq!(actual, case.outcome, "realm {:?}", case.realm_id);
    }
    drop(client);
    driver.await.unwrap().unwrap();
}

#[derive(Deserialize)]
struct ProviderCase {
    subdomain: String,
    policy: LoginPolicy,
    catalog: Vec<ProviderEntry>,
    expected: Vec<ProviderAdvertisement>,
}

#[tokio::test]
#[ignore = "requires a disposable project database and Django HTTP references"]
async fn public_providers_follow_current_methods_and_realm_scope() {
    let socket = env::var("ZULGOLD_SUBDOMAIN_PG_SOCKET").unwrap();
    let database = env::var("ZULGOLD_SUBDOMAIN_PG_DATABASE").unwrap();
    let port = env::var("ZULGOLD_SUBDOMAIN_PG_PORT")
        .unwrap()
        .parse()
        .unwrap();
    let file = env::var("ZULGOLD_PUBLIC_PROVIDERS_REFERENCE").unwrap();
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
    let cases: Vec<ProviderCase> = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
    assert_eq!(cases.len(), 3);
    for case in cases {
        let ResolvedLogin::Available(flags) =
            read_login_flags(&client, &case.subdomain, &case.policy)
                .await
                .unwrap()
        else {
            panic!("expected configured realm or root advertisement");
        };
        let scope = flags.realm_id.map(|_| case.subdomain.as_str());
        let actual = external_provider_advertisements(&case.catalog, &flags, scope).unwrap();
        assert_eq!(
            actual,
            case.expected.iter().collect::<Vec<_>>(),
            "realm {:?}",
            case.subdomain
        );
    }
    drop(client);
    driver.await.unwrap().unwrap();
}
