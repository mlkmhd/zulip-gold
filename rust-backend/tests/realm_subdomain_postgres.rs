#![cfg(all(feature = "http", unix))]

use std::{
    collections::{BTreeMap, HashSet},
    env, fs,
    io::{Read, Write},
    net::{SocketAddr, TcpStream},
    path::Path,
    sync::Arc,
    time::Duration,
};

use axum::{
    Router,
    body::Body,
    extract::{Path as RoutePath, State},
    http::{HeaderMap, Method, Response, StatusCode, header},
    response::IntoResponse,
    routing::any,
};
use serde::Deserialize;

use _zulip_backend::http::realm_subdomain_response::{SubdomainPolicy, SubdomainResponses};
use _zulip_backend::realm_subdomain::{ReservationInputs, read_availability};
use tokio::net::TcpListener;
use tokio_postgres::{Client, Config, NoTls};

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
    let client = Arc::new(client);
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
    compare_http_reference(Arc::clone(&client)).await;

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

#[derive(Deserialize)]
struct HttpCase {
    method: String,
    language: String,
    cookie: Option<String>,
    path: String,
    status: u16,
    body: String,
    headers: BTreeMap<String, Option<String>>,
}

#[derive(Deserialize)]
struct DjangoReference {
    host: String,
    cases: Vec<HttpCase>,
}

struct Rehearsal {
    replies: SubdomainResponses,
    client: Arc<Client>,
    host: String,
    policy: SubdomainPolicy,
}

async fn fixture_subdomain(
    State(state): State<Arc<Rehearsal>>,
    RoutePath(name): RoutePath<String>,
    method: Method,
    headers: HeaderMap,
) -> Response<Body> {
    if headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok())
        != Some(state.host.as_str())
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    state
        .replies
        .read(
            &state.client,
            &method,
            &headers,
            &name,
            &state.policy.inputs(),
        )
        .await
        .unwrap()
        .map(Body::from)
}

async fn private_http(address: SocketAddr, request: String) -> String {
    tokio::task::spawn_blocking(move || {
        let timeout = Duration::from_secs(3);
        let mut connection = TcpStream::connect_timeout(&address, timeout).unwrap();
        connection.set_write_timeout(Some(timeout)).unwrap();
        connection.set_read_timeout(Some(timeout)).unwrap();
        connection.write_all(request.as_bytes()).unwrap();
        let mut response = String::new();
        connection.read_to_string(&mut response).unwrap();
        response
    })
    .await
    .unwrap()
}

async fn compare_http_reference(client: Arc<Client>) {
    let source = env::var("ZULGOLD_SUBDOMAIN_HTTP_REFERENCE").unwrap();
    let locale = env::var("ZULGOLD_SUBDOMAIN_LOCALE").unwrap();
    let source = Path::new(&source);
    let reference: DjangoReference = serde_json::from_slice(&fs::read(source).unwrap()).unwrap();
    let policy_file = source.with_extension("policy.json");
    let policy = SubdomainPolicy::from_file(&policy_file).unwrap();
    {
        use std::{
            fs::Permissions,
            os::unix::fs::{PermissionsExt, symlink},
        };
        let parent = source.parent().unwrap();
        let link = parent.join("reader-policy-symlink.json");
        symlink(&policy_file, &link).unwrap();
        assert!(SubdomainPolicy::from_file(&link).is_err());
        fs::remove_file(link).unwrap();
        let nonprivate = parent.join("reader-policy-nonprivate.json");
        fs::copy(&policy_file, &nonprivate).unwrap();
        fs::set_permissions(&nonprivate, Permissions::from_mode(0o644)).unwrap();
        assert!(SubdomainPolicy::from_file(&nonprivate).is_err());
        fs::remove_file(nonprivate).unwrap();
    }
    assert_eq!(reference.host, "testserver");
    assert_eq!(reference.cases.len(), 46);
    assert!(reference.cases.iter().any(|case| {
        case.language == "fr"
            && case.path.ends_with("/zulip")
            && case.method == "GET"
            && !case.body.contains("already in use")
    }));
    let app = Router::new()
        .route("/api/v1/realm/subdomain/{name}", any(fixture_subdomain))
        .route("/json/realm/subdomain/{name}", any(fixture_subdomain))
        .with_state(Arc::new(Rehearsal {
            replies: SubdomainResponses::from_catalogs(Path::new(&locale)).unwrap(),
            client,
            host: reference.host.clone(),
            policy,
        }));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    for case in reference.cases {
        let mut request = format!(
            "{} {} HTTP/1.1\r\nHost: {}\r\nAccept-Language: {}\r\nConnection: close\r\n",
            case.method, case.path, reference.host, case.language
        );
        if let Some(cookie) = case.cookie {
            request.push_str(&format!("Cookie: {cookie}\r\n"));
        }
        request.push_str("\r\n");
        let raw = private_http(address, request).await;
        let (head, body) = raw.split_once("\r\n\r\n").unwrap();
        let (status, raw_headers) = head.split_once("\r\n").unwrap();
        let description = format!("{} {} [{}]", case.method, case.path, case.language);
        assert_eq!(
            status
                .split_ascii_whitespace()
                .nth(1)
                .unwrap()
                .parse::<u16>()
                .unwrap(),
            case.status,
            "{description}",
        );
        assert_eq!(body.as_bytes(), case.body.as_bytes(), "{description}");
        let mut selected = BTreeMap::new();
        for row in raw_headers.split("\r\n") {
            let (key, value) = row.split_once(':').unwrap();
            selected.insert(key.to_ascii_lowercase(), value.trim());
        }
        for (key, expected) in case.headers {
            assert_eq!(
                selected.get(&key.to_ascii_lowercase()).copied(),
                expected.as_deref(),
                "{description}: {key}",
            );
        }
    }

    let response = private_http(
        address,
        "GET /json/realm/subdomain/zulip HTTP/1.1\r\nHost: other.testserver\r\nConnection: close\r\n\r\n".to_owned(),
    ).await;
    assert!(response.starts_with("HTTP/1.1 400 "));
    let unmapped = private_http(
        address,
        "GET /json/realm/subdomains/zulip HTTP/1.1\r\nHost: testserver\r\nConnection: close\r\n\r\n".to_owned(),
    ).await;
    assert!(unmapped.starts_with("HTTP/1.1 404 "));

    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());
}
