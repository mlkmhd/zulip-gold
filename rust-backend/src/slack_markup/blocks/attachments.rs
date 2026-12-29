use serde_json::Value;

use super::{Block, join_pieces, link, optional_list, render_block, valid_http_url};
use crate::global_time::format_unix_global_time;

pub fn prepare_attachments(source: &str) -> Option<Vec<String>> {
    let message: Value = serde_json::from_str(source).ok()?;
    optional_list(message.get("attachments"))?
        .iter()
        .map(render_attachment)
        .collect()
}

fn field(value: Option<&Value>) -> Option<Option<&str>> {
    match value {
        Some(Value::String(value)) if !value.is_empty() => Some(Some(value)),
        value if !is_present(value) => Some(None),
        _ => None,
    }
}

fn is_present(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null | Value::Bool(false)) => false,
        Some(Value::Number(value)) => value.as_f64() != Some(0.0),
        Some(Value::String(value)) => !value.is_empty(),
        Some(Value::Array(value)) => !value.is_empty(),
        Some(Value::Object(value)) => !value.is_empty(),
        Some(Value::Bool(true)) => true,
    }
}

fn render_attachment(attachment: &Value) -> Option<String> {
    let attachment = attachment.as_object()?;
    let mut pieces = Vec::new();
    if let Some(title) = field(attachment.get("title"))? {
        let heading = match attachment
            .get("title_link")
            .filter(|link| is_present(Some(link)))
        {
            Some(url) => link(title, valid_http_url(url)?),
            None => title.to_owned(),
        };
        pieces.push(format!("## {heading}"));
    }
    for name in ["pretext", "text"] {
        if let Some(text) = field(attachment.get(name))? {
            pieces.push(text.to_owned());
        }
    }
    if let Some(fields) = attachment.get("fields") {
        pieces.push(render_fields(fields)?);
    }
    for block in optional_list(attachment.get("blocks"))? {
        if let Block::Rendered(text) = render_block(block)? {
            pieces.push(text);
        }
    }
    if let Some(url) = attachment
        .get("image_url")
        .filter(|url| is_present(Some(url)))
    {
        pieces.push(link("", valid_http_url(url)?));
    }
    if let Some(footer) = field(attachment.get("footer"))? {
        pieces.push(footer.to_owned());
    }
    if let Some(timestamp) = attachment
        .get("ts")
        .filter(|timestamp| is_present(Some(timestamp)))
    {
        let seconds = timestamp.as_i64().or_else(|| {
            let value: f64 = timestamp.as_str()?.trim().parse().ok()?;
            value.is_finite().then_some(value as i64)
        })?;
        pieces.push(format_unix_global_time(seconds)?);
    }
    Some(join_pieces(&pieces))
}

fn render_fields(fields: &Value) -> Option<String> {
    let mut rows = Vec::new();
    for field_row in fields.as_array()? {
        let fields = field_row.as_object()?;
        let title = field(fields.get("title"))?;
        let value = field(fields.get("value"))?;
        match (title, value) {
            (Some(title), Some(value)) => rows.push(format!("*{title}*: {value}")),
            (Some(title), None) => rows.push(format!("*{title}*")),
            (None, Some(value)) => rows.push(value.to_owned()),
            (None, None) => (),
        }
    }
    Some(rows.join("\n"))
}
