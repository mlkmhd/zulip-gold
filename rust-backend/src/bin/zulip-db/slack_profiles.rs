use std::{
    collections::HashMap,
    io::{self, BufWriter, Write},
};

use serde::{Deserialize, Deserializer, Serialize};

use super::Result;

const DEFAULT_TIMEZONE: &str = "America/New_York";
const OWNER: i32 = 100;
const ADMINISTRATOR: i32 = 200;
const MEMBER: i32 = 400;
const GUEST: i32 = 600;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Account {
    email_key: String,
    user: User,
}

#[derive(Deserialize)]
struct User {
    name: String,
    is_mirror_dummy: bool,
    deleted: Option<bool>,
    #[serde(default, deserialize_with = "present_name")]
    real_name: Option<Option<String>>,
    profile: Profile,
    tz: Option<String>,
    #[serde(default)]
    is_primary_owner: bool,
    #[serde(default)]
    is_owner: bool,
    #[serde(default)]
    is_admin: bool,
    #[serde(default)]
    is_restricted: bool,
    #[serde(default)]
    is_ultra_restricted: bool,
    #[serde(default)]
    is_bot: bool,
}

#[derive(Deserialize)]
struct Profile {
    #[serde(default, deserialize_with = "present_name")]
    real_name: Option<Option<String>>,
}

fn present_name<'de, D: Deserializer<'de>>(
    input: D,
) -> std::result::Result<Option<Option<String>>, D::Error> {
    Option::deserialize(input).map(Some)
}

#[derive(Serialize)]
struct Row {
    user_id: usize,
    profile: Option<ProfileFields>,
}

#[derive(Serialize)]
struct ProfileFields {
    active: bool,
    bot: bool,
    full_name: String,
    role: i32,
    timezone: String,
}

pub(super) fn plan() -> Result<()> {
    let accounts: Vec<Account> = serde_json::from_reader(io::stdin().lock())?;
    let mut next_id = 1;
    let mut emails = HashMap::new();
    let mut rows = Vec::with_capacity(accounts.len());
    for Account { email_key, user } in accounts {
        let row = if let Some(user_id) = emails.get(&email_key) {
            Row {
                user_id: *user_id,
                profile: None,
            }
        } else {
            let user_id = if user.is_primary_owner {
                0
            } else {
                let id = next_id;
                next_id += 1;
                id
            };
            emails.insert(email_key, user_id);
            Row {
                user_id,
                profile: Some(profile(user)?),
            }
        };
        rows.push(row);
    }
    let mut output = BufWriter::new(io::stdout().lock());
    serde_json::to_writer(&mut output, &rows)?;
    writeln!(output)?;
    output.flush()?;
    Ok(())
}

fn profile(user: User) -> Result<ProfileFields> {
    let full_name = if user.deleted == Some(false) {
        user.real_name
            .ok_or("Missing active Slack account name")?
            .filter(|name| !name.is_empty())
            .unwrap_or(user.name)
    } else if user.is_mirror_dummy {
        match user.profile.real_name {
            Some(name) => name.ok_or("Invalid Slack mirror account name")?,
            None => user.name,
        }
    } else {
        user.name
    };
    let role = if user.is_restricted || user.is_ultra_restricted {
        GUEST
    } else if user.is_primary_owner || user.is_owner {
        OWNER
    } else if user.is_admin {
        ADMINISTRATOR
    } else {
        MEMBER
    };
    Ok(ProfileFields {
        active: !user.deleted.unwrap_or(false) && !user.is_mirror_dummy,
        bot: user.is_bot || full_name.to_lowercase() == "slackbot",
        full_name,
        role,
        timezone: user
            .tz
            .filter(|timezone| timezone.contains('/'))
            .unwrap_or_else(|| DEFAULT_TIMEZONE.to_owned()),
    })
}
