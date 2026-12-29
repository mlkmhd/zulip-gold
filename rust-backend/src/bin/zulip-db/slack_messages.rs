use std::{
    cmp::Ordering,
    fs::File,
    io::{self, BufReader, BufWriter, Write},
    path::Path,
};

use serde::Deserialize;
use serde_json::{Map, Value};

use super::{Result, local_files};

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ConversationKind {
    Channel,
    GroupDirectMessage,
    DirectMessage,
}

impl ConversationKind {
    fn message_field(&self) -> &'static str {
        match self {
            Self::Channel => "channel_name",
            Self::GroupDirectMessage => "mpim_name",
            Self::DirectMessage => "pm_name",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Conversation {
    name: String,
    kind: ConversationKind,
}

pub(super) fn read_day(path: &Path, day: &str) -> Result<()> {
    let root = local_files::open_root(path)?;
    let conversations: Vec<Conversation> = serde_json::from_reader(io::stdin().lock())?;
    let conversations = conversations
        .iter()
        .map(|entry| (entry.name.as_str(), Some(entry.kind.message_field())));
    let mut output = BufWriter::new(io::stdout().lock());
    for (_, message) in sorted_messages(&root, day, conversations)? {
        serde_json::to_writer(&mut output, &message)?;
        output.write_all(b"\n")?;
    }
    output.flush()?;
    Ok(())
}

type TimedMessage = (f64, Map<String, Value>);

pub(super) fn sorted_messages<'a>(
    root: &File,
    day: &str,
    conversations: impl Iterator<Item = (&'a str, Option<&'a str>)>,
) -> Result<Vec<TimedMessage>> {
    check_day(day)?;
    let mut messages = Vec::new();
    for (name, field) in conversations {
        for mut message in read_messages(root, name, day)? {
            let timestamp =
                timestamp(message.get("ts")).ok_or("Invalid Slack message timestamp")?;
            if let Some(field) = field {
                message.insert(field.to_owned(), Value::String(name.to_owned()));
            }
            messages.push((timestamp, message));
        }
    }
    // Preserve export order when two messages have the same timestamp.
    messages.sort_by(|left, right| left.0.partial_cmp(&right.0).unwrap_or(Ordering::Equal));
    Ok(messages)
}

fn check_day(day: &str) -> Result<()> {
    local_files::check_component(day)?;
    if !day.ends_with(".json") {
        return Err("Expected a Slack export JSON filename".into());
    }
    Ok(())
}

pub(super) fn read_messages(
    root: &File,
    conversation: &str,
    day: &str,
) -> Result<Vec<Map<String, Value>>> {
    check_day(day)?;
    local_files::check_component(conversation)?;
    let archive = format!("{conversation}/{day}");
    let input = local_files::open_optional(root, &archive)?.ok_or("Missing Slack export day")?;
    let mut messages: Vec<Map<String, Value>> = serde_json::from_reader(BufReader::new(input))?;
    messages.retain(|message| {
        message.get("user").and_then(Value::as_str) != Some("U00")
            && message.get("mimetype").and_then(Value::as_str) != Some("application/vnd.slack-docs")
    });
    Ok(messages)
}

pub(super) fn timestamp(value: Option<&Value>) -> Option<f64> {
    let value = value?;
    value
        .as_f64()
        .or_else(|| value.as_str()?.trim().parse().ok())
        .filter(|timestamp| timestamp.is_finite())
}
