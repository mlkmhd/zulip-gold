use std::fmt::Write as _;

use serde_json::Value;
use url::{Host, Url};

mod attachments;
pub use attachments::prepare_attachments;

pub fn prepare_blocks(source: &str) -> Option<Vec<String>> {
    let message: Value = serde_json::from_str(source).ok()?;
    let raw = message.get("text")?.as_str()?;
    let blocks = optional_list(message.get("blocks"))?;
    let mut pieces = Vec::with_capacity(blocks.len().max(1));
    for block in blocks {
        match render_block(block)? {
            Block::Rendered(fragment) => pieces.push(fragment),
            Block::Raw => {
                // The reference keeps preceding blocks when rich text needs its raw value.
                pieces.push(raw.to_owned());
                break;
            }
        }
    }
    if pieces.iter().all(String::is_empty) {
        pieces.push(raw.to_owned());
    }
    Some(pieces)
}

enum Block {
    Rendered(String),
    Raw,
}

fn render_block(block: &Value) -> Option<Block> {
    let fragment = match block.get("type")?.as_str()? {
        "context" => render_context(optional_list(block.get("elements"))?)?,
        "divider" => "----".to_owned(),
        "header" => format!("## {}", text(block.get("text")?, true)?),
        "image" => {
            let url = valid_http_url(block.get("image_url")?)?;
            let alt = block.get("alt_text")?.as_str()?;
            let label = match block.get("title") {
                Some(title) => text(title, true)?,
                None => alt,
            };
            link(label, url)
        }
        "section" => render_section(block)?,
        "rich_text" => return Some(Block::Raw),
        "call" | "contact_card" | "file" | "table" | "video" | "actions" | "input"
        | "condition" => String::new(),
        _ => return None,
    };
    Some(Block::Rendered(fragment))
}

fn render_context(elements: &[Value]) -> Option<String> {
    let mut pieces = Vec::new();
    for element in elements {
        let fragment = match element.get("type")?.as_str()? {
            "image" => render_element(element)?,
            "plain_text" | "mrkdwn" => text(element, false)?.to_owned(),
            _ => return None,
        };
        pieces.push(fragment);
    }
    Some(join_pieces(&pieces))
}

fn render_section(block: &Value) -> Option<String> {
    let mut pieces = Vec::new();
    if let Some(value) = block.get("text") {
        pieces.push(text(value, false)?.to_owned());
    }
    if let Some(accessory) = block.get("accessory") {
        pieces.push(render_element(accessory)?);
    }
    if let Some(fields) = block.get("fields") {
        let fields: Vec<&str> = fields
            .as_array()?
            .iter()
            .map(|field| text(field, false))
            .collect::<Option<_>>()?;
        match fields.as_slice() {
            [field] => pieces.push((*field).to_owned()),
            _ => pieces.push(render_table(&fields)),
        }
    }
    Some(join_pieces(&pieces))
}

fn render_element(element: &Value) -> Option<String> {
    if element.get("type")?.as_str()? != "image" {
        return Some(String::new());
    }
    Some(link(
        element.get("alt_text")?.as_str()?,
        valid_http_url(element.get("image_url")?)?,
    ))
}

fn render_table(fields: &[&str]) -> String {
    let mut table = String::from("| | |\n|-|-|\n");
    for row in fields.chunks(2) {
        let left = row[0].replace(['\n', '|'], " ");
        let right = row.get(1).copied().unwrap_or("").replace(['\n', '|'], " ");
        writeln!(table, "| {left} | {right} |").expect("writing to a string does not fail");
    }
    table
}

fn optional_list(value: Option<&Value>) -> Option<&[Value]> {
    match value {
        None | Some(Value::Null | Value::Bool(false)) => Some(&[]),
        Some(Value::String(text)) if text.is_empty() => Some(&[]),
        Some(value) => value.as_array().map(Vec::as_slice),
    }
}

fn text(value: &Value, plain: bool) -> Option<&str> {
    match value.get("type")?.as_str()? {
        "plain_text" => value.get("text")?.as_str(),
        "mrkdwn" if !plain => value.get("text")?.as_str(),
        _ => None,
    }
}

fn link(label: &str, url: &str) -> String {
    format!("[{label}]({url})")
}

fn valid_http_url(value: &Value) -> Option<&str> {
    let source = value.as_str()?;
    if source.len() > 2_048
        || source
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control() || ch == '\\')
    {
        return None;
    }
    let (scheme, remainder) = source.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("https") && !scheme.eq_ignore_ascii_case("http") {
        return None;
    }
    let authority = remainder.split(['/', '?', '#']).next()?;
    let host = match authority.split_once(':') {
        Some((host, port))
            if (1..=5).contains(&port.len()) && port.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            host
        }
        Some(_) => return None,
        None => authority,
    };
    let url = Url::parse(source).ok()?;
    if host.len() > 253 || !url.host_str()?.eq_ignore_ascii_case(host) {
        return None;
    }
    if let Host::Domain(domain) = url.host()? {
        let original_domain = domain;
        let domain = domain.strip_suffix('.').unwrap_or(domain);
        let tld = domain.rsplit_once('.').map(|(_, tld)| tld);
        if original_domain != "localhost"
            && (tld.is_none_or(|tld| {
                tld.len() < 2 || !tld.bytes().all(|byte| byte.is_ascii_alphabetic())
            }) || !domain.split('.').all(|label| {
                (1..=63).contains(&label.len())
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            }))
        {
            return None;
        }
    }
    Some(source)
}

fn join_pieces(pieces: &[String]) -> String {
    pieces
        .iter()
        .map(|text| {
            text.trim_matches(|ch: char| ch.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&ch))
        })
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}
