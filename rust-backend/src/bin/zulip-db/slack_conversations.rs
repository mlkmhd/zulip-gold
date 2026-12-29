use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{self, BufReader, BufWriter, Write},
    path::Path,
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;

use super::{Result, local_files};

#[derive(Deserialize)]
struct Channel {
    id: String,
    name: String,
    purpose: Purpose,
    created: Value,
    is_archived: bool,
    members: Vec<String>,
}

#[derive(Deserialize)]
struct Purpose {
    value: String,
}

#[derive(Deserialize)]
struct Conversation {
    id: String,
    name: Option<String>,
    members: Vec<String>,
}

#[derive(Default, Serialize)]
struct Plan {
    channels: Vec<ChannelRow>,
    direct_messages: Vec<DirectMessageRow>,
    subscriptions: Vec<Subscription>,
}

#[derive(Serialize)]
struct ChannelRow {
    name: String,
    slack_id: String,
    stream_id: usize,
    recipient_id: usize,
    created: f64,
    description: String,
    archived: bool,
    private: bool,
    default_id: Option<usize>,
}

#[derive(Serialize)]
struct DirectMessageRow {
    slack_id: String,
    name: Option<String>,
    group_id: usize,
    group_size: usize,
    recipient_id: usize,
}

#[derive(Serialize)]
struct Subscription {
    recipient_id: usize,
    user_id: i64,
    subscription_id: usize,
}

pub(super) fn plan(directory: &Path) -> Result<()> {
    let root = local_files::open_root(directory)?;
    let users: HashMap<String, i64> = serde_json::from_reader(io::stdin().lock())?;
    let plan = build(&root, &users)?;
    let mut output = BufWriter::new(io::stdout().lock());
    serde_json::to_writer(&mut output, &plan)?;
    writeln!(output)?;
    output.flush()?;
    Ok(())
}

fn build(root: &File, users: &HashMap<String, i64>) -> Result<Plan> {
    let public = read::<Channel>(root, "channels.json")?.ok_or("Missing Slack channels.json")?;
    let private = read::<Channel>(root, "groups.json")?.unwrap_or_default();
    let mut plan = Plan::default();
    let mut default_id = 0;
    for (private, channels) in [(false, public), (true, private)] {
        for channel in channels {
            let stream_id = plan.channels.len();
            let created = channel
                .created
                .as_f64()
                .or_else(|| channel.created.as_str()?.trim().parse().ok())
                .filter(|value| value.is_finite())
                .ok_or("Invalid Slack channel creation date")?;
            let default = (!channel.is_archived
                && matches!(channel.name.as_str(), "general" | "random"))
            .then(|| {
                let id = default_id;
                default_id += 1;
                id
            });
            plan.add_members(users, &channel.members, stream_id)?;
            plan.channels.push(ChannelRow {
                name: channel.name,
                slack_id: channel.id,
                stream_id,
                recipient_id: stream_id,
                created,
                description: channel.purpose.value,
                archived: channel.is_archived,
                private,
                default_id: default,
            });
        }
    }
    for (group, file) in [(true, "mpims.json"), (false, "dms.json")] {
        for conversation in read::<Conversation>(root, file)?.unwrap_or_default() {
            let group_id = plan.direct_messages.len();
            let recipient_id = plan.channels.len() + group_id;
            let (name, group_size) = if group {
                (
                    Some(
                        conversation
                            .name
                            .ok_or("Missing Slack group conversation name")?,
                    ),
                    conversation.members.len(),
                )
            } else {
                (
                    None,
                    conversation.members.iter().collect::<HashSet<_>>().len(),
                )
            };
            plan.add_members(users, &conversation.members, recipient_id)?;
            plan.direct_messages.push(DirectMessageRow {
                slack_id: conversation.id,
                name,
                group_id,
                group_size,
                recipient_id,
            });
        }
    }
    Ok(plan)
}

fn read<T: DeserializeOwned>(root: &File, file: &str) -> Result<Option<Vec<T>>> {
    local_files::open_optional(root, file)?
        .map(|input| serde_json::from_reader(BufReader::new(input)).map_err(Into::into))
        .transpose()
}

impl Plan {
    fn add_members(
        &mut self,
        users: &HashMap<String, i64>,
        members: &[String],
        recipient_id: usize,
    ) -> Result<()> {
        let mut seen = HashSet::new();
        for member in members {
            let user_id = *users
                .get(member)
                .ok_or("Unknown Slack conversation member")?;
            if seen.insert(user_id) {
                self.subscriptions.push(Subscription {
                    subscription_id: self.subscriptions.len(),
                    recipient_id,
                    user_id,
                });
            }
        }
        Ok(())
    }
}
