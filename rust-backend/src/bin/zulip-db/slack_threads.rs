use std::{
    collections::BTreeMap,
    io::{self, BufWriter, Write},
    path::Path,
};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{Result, local_files, slack_activity::sender, slack_messages::sorted_messages};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    days: BTreeMap<String, Vec<String>>,
    parents: BTreeMap<String, String>,
}

#[derive(Serialize)]
struct Summary {
    counts: BTreeMap<String, u64>,
    parents: BTreeMap<String, String>,
}

pub(super) fn summarize(path: &Path) -> Result<()> {
    let root = local_files::open_root(path)?;
    let Request { days, mut parents } = serde_json::from_reader(io::stdin().lock())?;
    let mut counts = BTreeMap::new();
    for (day, names) in days {
        let conversations = names.iter().map(|name| (name.as_str(), None));
        for (_, message) in sorted_messages(&root, &day, conversations)? {
            let Some(thread) = message.get("thread_ts") else {
                continue;
            };
            if sender(&message)?.is_none_or(str::is_empty) {
                continue;
            }
            let subtype = message.get("subtype").and_then(Value::as_str);
            if matches!(
                subtype,
                Some(
                    "pinned_item"
                        | "unpinned_item"
                        | "channel_join"
                        | "channel_leave"
                        | "channel_name"
                )
            ) {
                continue;
            }
            let thread = thread.as_str().ok_or("Invalid Slack thread timestamp")?;
            let parent = message.get("ts").and_then(Value::as_str) == Some(thread);
            let owner = thread_owner(&message, subtype, parent)?;
            if parent
                && subtype != Some("thread_broadcast")
                && let Some(owner) = owner
            {
                parents.insert(thread.to_owned(), owner.to_owned());
            }
            let owner = owner
                .or_else(|| parents.get(thread).map(String::as_str))
                .ok_or("Missing Slack thread parent")?;
            if !parent {
                *counts.entry(format!("{thread}-{owner}")).or_insert(0) += 1;
            }
        }
    }
    let mut output = BufWriter::new(io::stdout().lock());
    serde_json::to_writer(&mut output, &Summary { counts, parents })?;
    writeln!(output)?;
    output.flush()?;
    Ok(())
}

fn thread_owner<'a>(
    message: &'a Map<String, Value>,
    subtype: Option<&str>,
    parent: bool,
) -> Result<Option<&'a str>> {
    let (record, field) = if subtype == Some("thread_broadcast") {
        let Some(root) = message.get("root") else {
            return Ok(None);
        };
        (
            root.as_object().ok_or("Invalid Slack broadcast root")?,
            "user",
        )
    } else if parent {
        (message, "user")
    } else {
        (message, "parent_user_id")
    };
    record
        .get(field)
        .or_else(|| record.get("bot_id"))
        .map(|owner| {
            owner
                .as_str()
                .ok_or_else(|| "Invalid Slack thread owner".into())
        })
        .transpose()
}
