use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io::{self, BufWriter, Write},
    path::Path,
};

use serde::Deserialize;
use serde_json::{Map, Value};

use super::{
    Result, local_files,
    slack_messages::{read_messages, timestamp},
};

const ACTIVE_WINDOW_SECONDS: f64 = 60.0 * 24.0 * 60.0 * 60.0;
const MESSAGE_THRESHOLD: u8 = 10;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ActivityRequest {
    now: f64,
    users: Vec<String>,
    mapping: HashMap<String, i64>,
    days: BTreeMap<String, Vec<String>>,
}

pub(super) fn classify(path: &Path) -> Result<()> {
    let root = local_files::open_root(path)?;
    let ActivityRequest {
        now,
        users,
        mapping,
        days,
    } = serde_json::from_reader(io::stdin().lock())?;
    let mut counts = HashMap::new();
    for (day, conversations) in days {
        for conversation in conversations {
            for message in read_messages(&root, &conversation, &day)? {
                let sent_at =
                    timestamp(message.get("ts")).ok_or("Invalid Slack message timestamp")?;
                let Some(user) = sender(&message)? else {
                    continue;
                };
                let count = counts.entry(user.to_owned()).or_insert(0u8);
                if now - sent_at < ACTIVE_WINDOW_SECONDS {
                    *count = MESSAGE_THRESHOLD + 1;
                } else if *count <= MESSAGE_THRESHOLD {
                    *count += 1;
                }
            }
        }
    }
    let mut idle_ids = BTreeSet::new();
    for user in users {
        if counts.get(&user).copied().unwrap_or(0) <= MESSAGE_THRESHOLD {
            idle_ids.insert(*mapping.get(&user).ok_or("Missing Slack user mapping")?);
        }
    }
    let mut output = BufWriter::new(io::stdout().lock());
    serde_json::to_writer(&mut output, &idle_ids)?;
    writeln!(output)?;
    output.flush()?;
    Ok(())
}

pub(super) fn sender(message: &Map<String, Value>) -> Result<Option<&str>> {
    let value = if let Some(user) = message.get("user") {
        Some(user)
    } else {
        match message.get("file") {
            Some(Value::Object(file)) if !file.is_empty() => file.get("user"),
            None | Some(Value::Null | Value::Object(_)) => message.get("bot_id"),
            Some(_) => return Err("Invalid Slack message file".into()),
        }
    };
    match value {
        Some(Value::String(user)) => Ok(Some(user)),
        None | Some(Value::Null) => Ok(None),
        Some(_) => Err("Invalid Slack message sender".into()),
    }
}
