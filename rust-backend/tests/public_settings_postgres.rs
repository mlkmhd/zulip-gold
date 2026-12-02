#![cfg(all(feature = "http", unix))]

use std::{env, fs};

use _zulip_backend::http::public_settings::{
    BrandingPolicy, BrandingRead, LoginFlags, LoginPolicy, ProviderAdvertisement, ProviderEntry,
    ResolvedLogin, SettingsContext, SettingsPolicy, SettingsResponse, SettingsResponses,
    external_provider_advertisements, read_login_flags, read_public_branding,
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

#[test]
#[ignore = "requires a disposable Django public settings export"]
fn public_static_settings_export_matches_django_response() {
    let source = env::var("ZULGOLD_PUBLIC_POLICY_REFERENCE").unwrap();
    let source = std::path::Path::new(&source);
    let response: serde_json::Value = serde_json::from_slice(&fs::read(source).unwrap()).unwrap();
    let raw = fs::read(source.with_extension("policy.json")).unwrap();
    let policies = SettingsPolicy::from_export(&raw).unwrap();
    assert_eq!(policies.zulip_version, response["zulip_version"]);
    assert_eq!(policies.zulip_merge_base, response["zulip_merge_base"]);
    assert_eq!(
        policies.zulip_feature_level,
        response["zulip_feature_level"]
    );
    assert_eq!(
        policies.push_notifications_enabled,
        response["push_notifications_enabled"]
    );
    assert_eq!(policies.branding.root_domain_uri, response["realm_url"]);
    assert_eq!(policies.root_subdomain_aliases, ["www", "entry"]);
    assert_eq!(
        policies.login.methods.len() + 1,
        response["authentication_methods"]
            .as_object()
            .unwrap()
            .len()
    );
    assert!(SettingsPolicy::from_export(b"{}").is_err());
    let mut invalid: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    invalid["format"] = serde_json::json!(4);
    assert!(SettingsPolicy::from_export(&serde_json::to_vec(&invalid).unwrap()).is_err());
}

#[derive(Deserialize)]
struct SettingsWireCase {
    subdomain: String,
    agent: Option<String>,
    language: String,
    method: String,
    status: u16,
    body: String,
    headers: std::collections::BTreeMap<String, Option<String>>,
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL fixture and Django wire responses"]
async fn public_settings_composer_matches_anonymous_django_responses() {
    use axum::http::{HeaderMap, HeaderValue, Method, header};
    use tokio_postgres::IsolationLevel;

    let socket = env::var("ZULGOLD_SUBDOMAIN_PG_SOCKET").unwrap();
    let database = env::var("ZULGOLD_SUBDOMAIN_PG_DATABASE").unwrap();
    let port = env::var("ZULGOLD_SUBDOMAIN_PG_PORT")
        .unwrap()
        .parse()
        .unwrap();
    let file = env::var("ZULGOLD_PUBLIC_WIRE_REFERENCE").unwrap();
    let locale = env::var("ZULGOLD_SUBDOMAIN_LOCALE").unwrap();
    assert!(socket.starts_with('/'));
    assert_eq!(database, "restored_current");
    let (mut client, connection) = Config::new()
        .host_path(socket)
        .port(port)
        .dbname(&database)
        .user("fixture")
        .connect(NoTls)
        .await
        .unwrap();
    let driver = tokio::spawn(connection);
    let tx = client
        .build_transaction()
        .read_only(true)
        .isolation_level(IsolationLevel::RepeatableRead)
        .start()
        .await
        .unwrap();
    let proof = tx
        .query_one(
            "SELECT inet_server_addr()::text, current_database(), current_setting('transaction_read_only')",
            &[],
        )
        .await
        .unwrap();
    assert!(proof.get::<_, Option<String>>(0).is_none());
    assert_eq!(proof.get::<_, String>(1), database);
    assert_eq!(proof.get::<_, String>(2), "on");
    let path = std::path::Path::new(&file);
    let cases: Vec<SettingsWireCase> = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let policy =
        SettingsPolicy::from_export(&fs::read(path.with_extension("policy.json")).unwrap())
            .unwrap();
    let composer = SettingsResponses::from_catalogs(std::path::Path::new(&locale)).unwrap();
    assert_eq!(cases.len(), 12);
    for case in cases {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::ACCEPT_LANGUAGE,
            HeaderValue::from_str(&case.language).unwrap(),
        );
        if let Some(agent) = &case.agent {
            headers.insert(header::USER_AGENT, HeaderValue::from_str(agent).unwrap());
        }
        let method: Method = case.method.parse().unwrap();
        let SettingsResponse::Ready(response) = composer
            .read(
                &tx,
                SettingsContext {
                    host_subdomain: &case.subdomain,
                    session_realm: None,
                },
                &policy,
                &method,
                &headers,
            )
            .await
            .unwrap()
        else {
            panic!(
                "unexpected fallback for {:?} {} {:?}",
                case.subdomain, method, case.agent
            );
        };
        let details = format!(
            "{method} {:?} {:?} {}",
            case.subdomain, case.agent, case.language
        );
        assert_eq!(response.status().as_u16(), case.status, "{details}");
        assert_eq!(
            String::from_utf8_lossy(response.body()),
            case.body,
            "{details}"
        );
        for (key, value) in case.headers {
            assert_eq!(
                response.headers().get(&key).map(|v| v.to_str().unwrap()),
                value.as_deref(),
                "{details} {key}"
            );
        }
    }
    tx.commit().await.unwrap();
    drop(client);
    driver.await.unwrap().unwrap();
}
