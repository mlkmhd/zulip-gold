use std::{
    collections::HashSet,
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

#[derive(Default, Serialize)]
struct Metadata {
    status: u32,
    content_type: Option<String>,
    retry_after: Option<String>,
    oauth_scopes: Option<String>,
}

fn main() -> Result<(), Box<dyn Error>> {
    if env::args_os().len() != 1 {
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

    let mut client = Easy::new();
    client.follow_location(false)?;
    client.connect_timeout(Duration::from_secs(10))?;
    client.timeout(Duration::from_secs(30))?;
    client.accept_encoding("")?;
    if let Some(ca_file) = env::var_os("CURL_CA_BUNDLE") {
        client.cainfo(ca_file)?;
    }
    let mut headers = List::new();
    headers.append(&format!("Authorization: Bearer {}", request.token))?;
    client.http_headers(headers)?;
    let (metadata, body) = match request.pagination {
        Some(pagination) => pages(&mut client, url, pagination)?,
        None => fetch(&mut client, &url)?,
    };
    let mut write = BufWriter::new(io::stdout().lock());
    serde_json::to_writer(&mut write, &metadata)?;
    write.write_all(b"\n")?;
    write.write_all(&body)?;
    write.flush()?;
    Ok(())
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
