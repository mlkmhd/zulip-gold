//! Opt-in realm subdomain availability for a configured canonical host.

use std::{collections::HashSet, error::Error, io, path::Path};

use axum::http::{HeaderMap, Method, Response, StatusCode, header};
use serde::{Deserialize, Serialize};
use tokio_postgres::Client;

use super::locale::Locales;
use crate::realm_subdomain::{Availability, ReservationInputs, read_availability};

/// Resolved policy supplied by the deployment's Django settings export.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubdomainPolicy {
    format: u32,
    root_landing_page: bool,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    social_auth_name: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    self_hosting_management_name: Option<String>,
    corporate: bool,
    zulip_names: HashSet<String>,
    generic_names: HashSet<String>,
}

impl SubdomainPolicy {
    #[cfg(unix)]
    pub fn from_file(path: &Path) -> io::Result<Self> {
        use std::{fs::OpenOptions, io::Read, os::unix::fs::OpenOptionsExt};

        // Reliably reject non-regular inputs without waiting on a pipe.
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        let metadata = file.metadata()?;
        use std::os::unix::fs::PermissionsExt;
        const MAX_BYTES: u64 = 65_536;
        if !metadata.is_file()
            || metadata.permissions().mode() & 0o077 != 0
            || metadata.len() > MAX_BYTES
        {
            return Err(invalid_policy());
        }
        let mut contents = Vec::new();
        file.take(MAX_BYTES + 1).read_to_end(&mut contents)?;
        if contents.len() as u64 > MAX_BYTES {
            return Err(invalid_policy());
        }
        Self::from_export(&contents)
    }

    pub fn from_export(contents: &[u8]) -> io::Result<Self> {
        let policy: Self = serde_json::from_slice(contents).map_err(|_| invalid_policy())?;
        if policy.format != 1 || policy.zulip_names.is_empty() || policy.generic_names.is_empty() {
            return Err(invalid_policy());
        }
        Ok(policy)
    }

    pub fn inputs(&self) -> ReservationInputs<'_> {
        ReservationInputs {
            root_landing_page: self.root_landing_page,
            social_auth_name: self.social_auth_name.as_deref(),
            self_hosting_management_name: self.self_hosting_management_name.as_deref(),
            corporate: self.corporate,
            zulip_names: &self.zulip_names,
            generic_names: &self.generic_names,
        }
    }
}

fn invalid_policy() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid subdomain policy export",
    )
}

#[cfg(unix)]
struct Pilot {
    database: super::database::Database,
    host: String,
    policy: SubdomainPolicy,
    responses: SubdomainResponses,
}

#[cfg(unix)]
fn canonical_host(value: &str) -> bool {
    let (host, valid_port) = match value.split_once(':') {
        Some((host, port)) => (
            host,
            port.bytes().all(|byte| byte.is_ascii_digit())
                && port.parse::<u16>().is_ok_and(|port| port != 0),
        ),
        None => (value, true),
    };
    valid_port
        && !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        })
}

#[cfg(unix)]
pub async fn pilot_router(
    database: &str,
    host: &str,
    policy_file: &Path,
    locale_dir: &Path,
) -> Result<axum::Router, Box<dyn Error>> {
    use std::sync::Arc;

    use axum::{Router, routing::any};

    if !canonical_host(host) {
        return Err("Subdomain availability pilot requires one canonical Host header".into());
    }
    let pilot = Arc::new(Pilot {
        database: super::database::Database::connect(database, true).await?,
        host: host.to_owned(),
        policy: SubdomainPolicy::from_file(policy_file)?,
        responses: SubdomainResponses::from_catalogs(locale_dir)?,
    });
    Ok(Router::new()
        .route("/api/v1/realm/subdomain/{name}", any(read_pilot))
        .route("/json/realm/subdomain/{name}", any(read_pilot))
        .with_state(pilot))
}

#[cfg(unix)]
async fn read_pilot(
    axum::extract::State(pilot): axum::extract::State<std::sync::Arc<Pilot>>,
    uri: axum::http::Uri,
    axum::extract::Path(name): axum::extract::Path<String>,
    method: Method,
    headers: HeaderMap,
) -> axum::response::Response {
    use axum::{body::Body, response::IntoResponse};

    let mut hosts = headers.get_all(header::HOST).iter();
    if hosts.next().map(|value| value.as_bytes()) != Some(pilot.host.as_bytes())
        || hosts.next().is_some()
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    if !name
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        || !(uri.path() == format!("/api/v1/realm/subdomain/{name}")
            || uri.path() == format!("/json/realm/subdomain/{name}"))
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Ok(client) = pilot.database.client().await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    match pilot
        .responses
        .read(&client, &method, &headers, &name, &pilot.policy.inputs())
        .await
    {
        Ok(response) => response.map(Body::from),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[cfg(unix)]
    #[test]
    fn canonical_host_accepts_an_explicit_development_port() {
        for value in ["testserver", "localhost:9991", "zulip.example.com:443"] {
            assert!(canonical_host(value), "{value}");
        }
        for value in [
            "",
            ":9991",
            "localhost:",
            "localhost:+443",
            "localhost:0",
            "localhost:65536",
            "user@localhost:9991",
            "localhost:9991:443",
            "localhost:9991/path",
            "Bad.example",
        ] {
            assert!(!canonical_host(value), "{value}");
        }
    }

    fn example() -> serde_json::Value {
        json!({
            "format": 1,
            "root_landing_page": true,
            "social_auth_name": null,
            "self_hosting_management_name": "hosting",
            "corporate": false,
            "zulip_names": ["stream"],
            "generic_names": ["www"],
        })
    }

    #[test]
    fn accepts_the_exact_supported_export_and_requires_nullable_fields() {
        let original = example();
        let parse = |value: &serde_json::Value| {
            SubdomainPolicy::from_export(&serde_json::to_vec(value).unwrap())
        };
        let policy = parse(&original).unwrap();
        let inputs = policy.inputs();
        assert_eq!(inputs.social_auth_name, None);
        assert_eq!(inputs.self_hosting_management_name, Some("hosting"));
        assert!(inputs.root_landing_page);
        assert!(!inputs.corporate);
        assert!(inputs.zulip_names.contains("stream"));
        assert!(inputs.generic_names.contains("www"));
        for field in original.as_object().unwrap().keys() {
            let mut invalid = original.clone();
            invalid.as_object_mut().unwrap().remove(field);
            assert!(parse(&invalid).is_err(), "{field}");
        }
        let mut invalid = original.clone();
        invalid["format"] = json!(2);
        assert!(parse(&invalid).is_err());
        let mut invalid = original.clone();
        invalid["typo"] = json!(true);
        assert!(parse(&invalid).is_err());
        let mut invalid = original;
        invalid["generic_names"] = json!([]);
        assert!(parse(&invalid).is_err());
    }
}

pub struct SubdomainResponses(Locales);

#[derive(Serialize)]
struct Payload<'a> {
    result: &'static str,
    msg: &'a str,
}

impl SubdomainResponses {
    pub fn from_catalogs(directory: &Path) -> Result<Self, Box<dyn Error>> {
        Locales::load(directory).map(Self)
    }

    pub async fn read(
        &self,
        client: &Client,
        method: &Method,
        headers: &HeaderMap,
        name: &str,
        inputs: &ReservationInputs<'_>,
    ) -> Result<Response<Vec<u8>>, tokio_postgres::Error> {
        let language = Locales::for_request(headers);
        let response = Response::builder()
            .header(header::CONTENT_LANGUAGE, language)
            .header(header::VARY, "Accept-Language, Cookie");
        if !matches!(*method, Method::GET | Method::HEAD) {
            return Ok(response
                .status(StatusCode::METHOD_NOT_ALLOWED)
                .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
                .header(header::CONTENT_LENGTH, "0")
                .header(header::ALLOW, "GET, HEAD")
                .body(Vec::new())
                .expect("static response fields"));
        }
        let outcome = read_availability(client, name, false, inputs).await?;
        let source = match outcome {
            Availability::Available => "available",
            Availability::Unavailable => {
                "Subdomain is already in use. Please choose a different one."
            }
            Availability::ExtremalDash => "Subdomain cannot start or end with a '-'.",
            Availability::BadCharacter => {
                "Subdomain can only have lowercase letters, numbers, and '-'s."
            }
            Availability::TooShort => "Subdomain needs to have length 3 or greater.",
            Availability::Reserved => "Subdomain reserved. Please choose a different one.",
        };
        let msg = if outcome == Availability::Available {
            source
        } else {
            self.0.gettext(language, source)
        };
        let mut body = serde_json::to_vec(&Payload {
            result: "success",
            msg,
        })
        .expect("string payload is serializable");
        body.push(b'\n');
        let body_len = body.len();
        if *method == Method::HEAD {
            body.clear();
        }
        Ok(response
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::CONTENT_LENGTH, body_len)
            .body(body)
            .expect("valid response fields"))
    }
}
