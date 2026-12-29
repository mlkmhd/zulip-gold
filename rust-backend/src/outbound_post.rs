use std::time::Duration;

use curl::easy::{Easy, HttpVersion, List};

#[cfg(any(feature = "summary-provider", feature = "http"))]
pub(crate) const SUMMARY_MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const MAX_HEADERS_BYTES: usize = 64 * 1024;

pub(crate) struct Response {
    pub(crate) status: u32,
    #[cfg(any(feature = "outgoing-webhook", feature = "push-bouncer-transport"))]
    pub(crate) reason: Vec<u8>,
    pub(crate) headers: Vec<(Vec<u8>, Vec<u8>)>,
    pub(crate) body: Vec<u8>,
}

pub(crate) struct PostOptions<'a> {
    pub(crate) ca_bundle: &'a str,
    pub(crate) proxy: Option<(&'a str, &'static str)>,
    pub(crate) connect_timeout: Option<Duration>,
    pub(crate) deadline: Option<Duration>,
    pub(crate) idle_timeout: Option<Duration>,
    pub(crate) response_limit: Option<usize>,
    pub(crate) decode_compression: bool,
}

pub(crate) fn post(
    url: &str,
    body: &[u8],
    headers: Vec<(String, String)>,
    options: PostOptions<'_>,
    check_signals: impl FnMut() -> bool,
) -> Result<Response, curl::Error> {
    request(url, Some(body), headers, options, check_signals)
}

#[cfg(feature = "http")]
pub(crate) fn get(
    url: &str,
    headers: Vec<(String, String)>,
    options: PostOptions<'_>,
) -> Result<Response, curl::Error> {
    request(url, None, headers, options, || true)
}

fn request(
    url: &str,
    body: Option<&[u8]>,
    headers: Vec<(String, String)>,
    options: PostOptions<'_>,
    check_signals: impl FnMut() -> bool,
) -> Result<Response, curl::Error> {
    let mut client = Easy::new();
    client.url(url)?;
    client.progress(true)?;
    if let Some((proxy, role)) = options.proxy {
        client.proxy(proxy)?;
        client.noproxy("")?;
        let mut headers = List::new();
        headers.append(&format!("X-Smokescreen-Role: {role}"))?;
        client.proxy_headers(headers)?;
        client.path_as_is(true)?;
    } else {
        client.proxy("")?;
    }
    client.follow_location(false)?;
    client.http_version(HttpVersion::V11)?;
    if options.decode_compression {
        client.accept_encoding("")?;
    }
    client.cainfo(options.ca_bundle)?;
    if let Some(connect_timeout) = options.connect_timeout {
        client.connect_timeout(connect_timeout)?;
    }
    if let Some(deadline) = options.deadline {
        client.timeout(deadline)?;
    }
    if let Some(idle_timeout) = options.idle_timeout {
        client.low_speed_limit(1)?;
        client.low_speed_time(idle_timeout)?;
    }
    if let Some(limit) = options.response_limit {
        client.max_filesize(limit as u64)?;
    }
    let mut request_headers = List::new();
    for (name, value) in headers {
        // libcurl uses a semicolon to send a header with an empty value.
        if value.is_empty() {
            request_headers.append(&format!("{name};"))?;
        } else {
            request_headers.append(&format!("{name}: {value}"))?;
        }
    }
    if let Some(body) = body {
        request_headers.append("Expect:")?;
        client.post_fields_copy(body)?;
    }
    client.http_headers(request_headers)?;

    let mut body = Vec::new();
    let mut headers = Vec::new();
    let mut header_bytes = 0;
    let mut reading_headers = false;
    #[cfg(any(feature = "outgoing-webhook", feature = "push-bouncer-transport"))]
    let mut reason = Vec::new();
    {
        let mut transfer = client.transfer();
        let mut check_signals = check_signals;
        transfer.progress_function(move |_, _, _, _| check_signals())?;
        transfer.header_function(|line| {
            header_bytes += line.len();
            if header_bytes > MAX_HEADERS_BYTES {
                return false;
            }
            if line.starts_with(b"HTTP/") {
                headers.clear();
                #[cfg(any(feature = "outgoing-webhook", feature = "push-bouncer-transport"))]
                {
                    reason.clear();
                    if let Some(value) = line.splitn(3, |byte| *byte == b' ').nth(2) {
                        reason.extend_from_slice(value.trim_ascii_end());
                    }
                }
                reading_headers = true;
            } else if line == b"\r\n" || line == b"\n" {
                reading_headers = false;
            } else if reading_headers
                && let Some(colon) = line.iter().position(|byte| *byte == b':')
            {
                headers.push((
                    line[..colon].to_vec(),
                    line[colon + 1..].trim_ascii().to_vec(),
                ));
            }
            true
        })?;
        transfer.write_function(|chunk| {
            if options
                .response_limit
                .is_some_and(|limit| body.len() + chunk.len() > limit)
            {
                return Ok(0);
            }
            body.extend_from_slice(chunk);
            Ok(chunk.len())
        })?;
        transfer.perform()?;
    }
    Ok(Response {
        status: client.response_code()?,
        #[cfg(any(feature = "outgoing-webhook", feature = "push-bouncer-transport"))]
        reason,
        headers,
        body,
    })
}
