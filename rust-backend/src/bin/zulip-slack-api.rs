use std::{
    collections::{BTreeSet, HashSet},
    env,
    error::Error,
    io::{self, BufWriter, Write},
    thread,
    time::Duration,
};

use curl::easy::{Easy, List};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::Url;

const MAX_RESPONSE_BYTES: usize = 32 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    endpoint: String,
    token: String,
    #[serde(default)]
    query: Vec<(String, String)>,
    pagination: Option<Pagination>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pagination {
    member: String,
    limit: u32,
    #[serde(default)]
    stop_when_limited: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MediaRequest {
    url: String,
    proxy: String,
    ca_file: String,
}

#[derive(Default, Serialize)]
struct Metadata {
    status: u32,
    content_type: Option<String>,
    retry_after: Option<String>,
    oauth_scopes: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScopeRequest {
    token: String,
    required: BTreeSet<String>,
}

#[derive(Serialize)]
#[serde(tag = "result", rename_all = "snake_case")]
enum ScopeResult {
    UserToken,
    Authorized,
    EmptyScopes,
    InvalidToken,
    HttpError { status: u32 },
    MissingScopes { required: Vec<String> },
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if matches!(args.as_slice(), [command] if command == "validate-token") {
        let request = serde_json::from_reader(io::stdin().lock())?;
        serde_json::to_writer(io::stdout().lock(), &check_scopes(request)?)?;
        return Ok(());
    }
    if matches!(args.as_slice(), [command] if command == "download-avatar") {
        let request = serde_json::from_reader(io::stdin().lock())?;
        let (mut client, url) = media_client(request, &["ca.slack-edge.com"], 60)?;
        let (metadata, body) = fetch(&mut client, &url)?;
        return write_response(&metadata, &body);
    }
    if matches!(args.as_slice(), [command] if command == "download-image") {
        let request = serde_json::from_reader(io::stdin().lock())?;
        let (mut client, url) =
            media_client(request, &["emoji.slack-edge.com", "a.slack-edge.com"], 60)?;
        let (metadata, body) = fetch(&mut client, &url)?;
        return write_response(&metadata, &body);
    }
    if matches!(args.as_slice(), [command] if command == "download-attachment") {
        let request = serde_json::from_reader(io::stdin().lock())?;
        return download_attachment(request);
    }
    if !args.is_empty() {
        return Err("Read one Slack API request as JSON on standard input".into());
    }
    let request: Request = serde_json::from_reader(io::stdin().lock())?;
    if !matches!(
        request.endpoint.as_str(),
        "api.test" | "bots.info" | "emoji.list" | "team.info" | "users.info" | "users.list"
    ) || request.token.is_empty()
        || request.token.chars().any(char::is_control)
    {
        return Err("Expected a supported Slack import endpoint and bearer token".into());
    }
    let mut url = Url::parse("https://slack.com/api/")?.join(&request.endpoint)?;
    if !request.query.is_empty() {
        url.query_pairs_mut().extend_pairs(request.query);
    }

    let mut client = slack_client(&request.token)?;
    let (metadata, body) = match request.pagination {
        Some(pagination) => pages(&mut client, url, pagination)?,
        None => fetch(&mut client, &url)?,
    };
    write_response(&metadata, &body)
}

fn write_response(metadata: &Metadata, body: &[u8]) -> Result<(), Box<dyn Error>> {
    let mut write = BufWriter::new(io::stdout().lock());
    serde_json::to_writer(&mut write, metadata)?;
    write.write_all(b"\n")?;
    write.write_all(body)?;
    write.flush()?;
    Ok(())
}

fn client(timeout: u64) -> Result<Easy, Box<dyn Error>> {
    let mut client = Easy::new();
    client.follow_location(false)?;
    client.connect_timeout(Duration::from_secs(10))?;
    client.timeout(Duration::from_secs(timeout))?;
    client.accept_encoding("")?;
    if let Some(ca_file) = env::var_os("CURL_CA_BUNDLE") {
        client.cainfo(ca_file)?;
    }
    Ok(client)
}

fn media_client(
    request: MediaRequest,
    hosts: &[&str],
    timeout: u64,
) -> Result<(Easy, Url), Box<dyn Error>> {
    let url = Url::parse(&request.url)?;
    let proxy = Url::parse(&request.proxy)?;
    if url.scheme() != "https"
        || !url.host_str().is_some_and(|host| hosts.contains(&host))
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || proxy.scheme() != "http"
        || proxy.host().is_none()
        || !proxy.username().is_empty()
        || proxy.password().is_some()
        || proxy.path() != "/"
        || proxy.query().is_some()
        || proxy.fragment().is_some()
    {
        return Err("Expected a Slack media URL and the configured HTTP proxy".into());
    }
    let mut client = client(timeout)?;
    client.proxy(proxy.as_str())?;
    client.noproxy("")?;
    client.http_proxy_tunnel(true)?;
    client.cainfo(request.ca_file)?;
    let mut proxy_headers = List::new();
    proxy_headers.append("X-Smokescreen-Role: data_import")?;
    client.proxy_headers(proxy_headers)?;
    Ok((client, url))
}

fn download_attachment(request: MediaRequest) -> Result<(), Box<dyn Error>> {
    let (mut client, url) = media_client(request, &["files.slack.com"], 0)?;
    client.url(url.as_str())?;
    client.low_speed_limit(1)?;
    client.low_speed_time(Duration::from_secs(60))?;
    client.fail_on_error(true)?;

    let mut output = BufWriter::new(io::stdout().lock());
    {
        let mut transfer = client.transfer();
        transfer.write_function(|bytes| {
            if output.write_all(bytes).is_err() {
                return Ok(0);
            }
            Ok(bytes.len())
        })?;
        transfer.perform()?;
    }
    if client.response_code()? != 200 {
        return Err("Slack did not return an attachment".into());
    }
    output.flush()?;
    Ok(())
}

fn slack_client(token: &str) -> Result<Easy, Box<dyn Error>> {
    let mut client = client(30)?;
    let mut headers = List::new();
    headers.append(&format!("Authorization: Bearer {}", token))?;
    client.http_headers(headers)?;
    Ok(client)
}

fn check_scopes(request: ScopeRequest) -> Result<ScopeResult, Box<dyn Error>> {
    if request.token.starts_with("xoxp-") {
        return Ok(ScopeResult::UserToken);
    }
    if request.required.is_empty() {
        return Ok(ScopeResult::EmptyScopes);
    }
    if !request.token.starts_with("xoxb-") || request.token.chars().any(char::is_control) {
        return Ok(ScopeResult::InvalidToken);
    }
    let mut client = slack_client(&request.token)?;
    let url = Url::parse("https://slack.com/api/api.test")?;
    let (metadata, body) = fetch(&mut client, &url)?;
    if metadata.status != 200 {
        return Ok(ScopeResult::HttpError {
            status: metadata.status,
        });
    }
    let response: Value = serde_json::from_slice(&body)?;
    if response["ok"].as_bool() != Some(true) && response["error"].as_str() != Some("missing_scope")
    {
        return Ok(ScopeResult::InvalidToken);
    }
    let available: HashSet<_> = metadata
        .oauth_scopes
        .as_deref()
        .unwrap_or("")
        .split(',')
        .collect();
    let required: Vec<_> = request
        .required
        .into_iter()
        .filter(|scope| !available.contains(scope.as_str()))
        .collect();
    if required.is_empty() {
        Ok(ScopeResult::Authorized)
    } else {
        Ok(ScopeResult::MissingScopes { required })
    }
}

fn pages(
    client: &mut Easy,
    mut url: Url,
    pagination: Pagination,
) -> Result<(Metadata, Vec<u8>), Box<dyn Error>> {
    if url
        .query_pairs()
        .any(|(name, _)| matches!(name.as_ref(), "limit" | "cursor"))
    {
        return Err("Pagination owns the Slack limit and cursor parameters".into());
    }
    if pagination.limit != 0 {
        url.query_pairs_mut()
            .append_pair("limit", &pagination.limit.to_string());
    }
    let mut page = url.clone();
    let mut cursors = HashSet::new();
    let mut items = Vec::new();
    loop {
        let (metadata, body) = fetch(client, &page)?;
        if metadata.status == 429 && !pagination.stop_when_limited {
            let delay = metadata.retry_after.as_deref().map_or(Ok(1), str::parse)?;
            thread::sleep(Duration::from_secs(delay));
            continue;
        }
        if metadata.status != 200 {
            return Ok((metadata, body));
        }
        let mut response: Value = serde_json::from_slice(&body)?;
        if response["ok"].as_bool() != Some(true) {
            return Ok((metadata, body));
        }
        let values = response
            .get_mut(&pagination.member)
            .and_then(Value::as_array_mut)
            .ok_or("Expected a list in the Slack response")?;
        items.append(values);
        let cursor = response["response_metadata"]["next_cursor"]
            .as_str()
            .filter(|cursor| !cursor.is_empty());
        let Some(cursor) = cursor else {
            let body = serde_json::to_vec(&json!({"ok": true, (pagination.member): items}))?;
            return Ok((metadata, body));
        };
        if !cursors.insert(cursor.to_owned()) {
            return Err("Slack repeated an import cursor".into());
        }
        page = url.clone();
        page.query_pairs_mut().append_pair("cursor", cursor);
    }
}

fn fetch(client: &mut Easy, url: &Url) -> Result<(Metadata, Vec<u8>), Box<dyn Error>> {
    client.url(url.as_str())?;
    let mut metadata = Metadata::default();
    let mut body = Vec::new();
    {
        let mut transfer = client.transfer();
        transfer.header_function(|line| {
            if line.starts_with(b"HTTP/") {
                metadata = Metadata::default();
            } else if let Ok(line) = std::str::from_utf8(line)
                && let Some((name, value)) = line.split_once(':')
            {
                let destination = if name.eq_ignore_ascii_case("content-type") {
                    Some(&mut metadata.content_type)
                } else if name.eq_ignore_ascii_case("retry-after") {
                    Some(&mut metadata.retry_after)
                } else if name.eq_ignore_ascii_case("x-oauth-scopes") {
                    Some(&mut metadata.oauth_scopes)
                } else {
                    None
                };
                if let Some(destination) = destination {
                    *destination = Some(value.trim().to_owned());
                }
            }
            true
        })?;
        transfer.write_function(|data| {
            if data.len() > MAX_RESPONSE_BYTES.saturating_sub(body.len()) {
                return Ok(0);
            }
            body.extend_from_slice(data);
            Ok(data.len())
        })?;
        transfer.perform()?;
    }
    metadata.status = client.response_code()?;
    Ok((metadata, body))
}
