use std::{error::Error, time::Duration};

use axum::http::{Method, Uri, header};
use curl::easy::{Easy, List};
use openidconnect::{HttpRequest, HttpResponse};

const MAX_RESPONSE: usize = 1024 * 1024;

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

pub(super) struct Authorization {
    pub location: String,
    pub state: String,
    pub verifier: String,
}

pub(super) fn request_https(
    request: HttpRequest,
    provider_ca_pem: Option<&str>,
) -> Result<HttpResponse> {
    let url = request.uri().to_string();
    if !https_uri(&url) {
        return Err("External sign-in requests require HTTPS".into());
    }
    let mut client = Easy::new();
    client.url(&url)?;
    client.proxy("")?;
    client.follow_location(false)?;
    client.timeout(Duration::from_secs(8))?;
    client.max_filesize(MAX_RESPONSE as u64)?;
    if let Some(ca) = provider_ca_pem {
        client.ssl_cainfo_blob(ca.as_bytes())?;
    }
    match *request.method() {
        Method::GET => client.get(true)?,
        Method::POST => client.post_fields_copy(request.body())?,
        _ => return Err("Unsupported external sign-in HTTP method".into()),
    }
    let mut headers = List::new();
    for (name, value) in request.headers() {
        headers.append(&format!("{name}: {}", value.to_str()?))?;
    }
    client.http_headers(headers)?;
    let mut body = Vec::new();
    {
        let mut transfer = client.transfer();
        transfer.write_function(|bytes| {
            if body.len() + bytes.len() > MAX_RESPONSE {
                return Ok(0);
            }
            body.extend_from_slice(bytes);
            Ok(bytes.len())
        })?;
        transfer.perform()?;
    }
    let status = u16::try_from(client.response_code()?)?;
    let mut response = axum::http::Response::builder().status(status);
    if let Some(content_type) = client.content_type()? {
        response = response.header(header::CONTENT_TYPE, content_type);
    }
    Ok(response.body(body)?)
}

pub(super) fn https_uri(value: &str) -> bool {
    if value.contains(['#', '\\']) || value.chars().any(char::is_control) {
        return false;
    }
    value.parse::<Uri>().is_ok_and(|uri| {
        uri.scheme_str() == Some("https")
            && uri
                .authority()
                .is_some_and(|authority| !authority.as_str().contains('@'))
    })
}
