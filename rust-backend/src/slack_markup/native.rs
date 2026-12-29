use std::{borrow::Cow, convert::Infallible, sync::LazyLock};

use regex::Regex;
use serde::{Deserialize, Serialize};

static LEFT_BOUNDARY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\p{P}\p{Zs}\p{S}--[\p{Pf}\p{Pe}]]$").unwrap());
static RIGHT_BOUNDARY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\p{P}\p{Zs}\p{S}--[\p{Pi}\p{Ps}]]$").unwrap());
static USER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<@([a-zA-Z0-9]+)\|?([a-zA-Z0-9]+)?>").unwrap());
static LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"<(?:http://www\.|https://www\.|http://|https://|ftp://)?[a-z0-9]+(?:[-.][a-z0-9]+)*\.[a-z]{2,63}(?::[0-9]{1,5})?(?:/[^>]*)?\|?(?:\|[^>]+)?>").unwrap()
});
static MAILTO: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"<((?:mailto:)?[\p{L}\p{N}_.-]+@[\p{L}\p{N}_.-]+(?:\.[\p{L}\p{N}_]+)+)\|?(?:[\p{L}\p{N}_.-]+@[\p{L}\p{N}_.-]+(?:\.[\p{L}\p{N}_]+)+)?>").unwrap()
});

#[derive(Deserialize)]
pub struct DisplayRequest {
    text: String,
    #[serde(default)]
    users: Vec<User>,
    #[serde(default)]
    channels: Vec<Channel>,
}

#[derive(Deserialize)]
struct User {
    slack_id: String,
    id: i64,
    name: String,
    full_name: String,
}

#[derive(Deserialize)]
struct Channel {
    slack_id: String,
    name: String,
}

#[derive(Serialize)]
pub struct DisplayResponse {
    text: String,
    mentioned_users: Vec<i64>,
    has_link: bool,
}

impl DisplayRequest {
    pub fn convert(self) -> DisplayResponse {
        let mut text = super::format::<Infallible>(&self.text, |ch, left| {
            let boundary = if left {
                &*LEFT_BOUNDARY
            } else {
                &*RIGHT_BOUNDARY
            };
            Ok(boundary.is_match(ch.encode_utf8(&mut [0; 4])))
        })
        .unwrap()
        .unwrap_or(self.text);
        if let Some(mentions) = super::replace_workspace_mentions(text.as_bytes()) {
            text = String::from_utf8(mentions).expect("mention replacement preserves UTF-8");
        }
        for channel in self.channels {
            text = text.replace(
                &format!("<#{}|{}>", channel.slack_id, channel.name),
                &format!("#**{}**", channel.name),
            );
        }
        let mut mentioned_users = Vec::new();
        let text = text
            .split(' ')
            .map(|token| {
                let Some(capture) = USER.captures(token) else {
                    return Cow::Borrowed(token);
                };
                let account = self.users.iter().find(|account| {
                    account.slack_id == capture[1]
                        && capture
                            .get(2)
                            .is_none_or(|name| account.name == name.as_str())
                });
                let Some(account) = account else {
                    return Cow::Borrowed(token);
                };
                mentioned_users.push(account.id);
                let mention = format!("@**{}**", account.full_name);
                // The original importer resolves the first mention in each space-delimited token.
                Cow::Owned(
                    USER.replace_all(token, regex::NoExpand(&mention))
                        .into_owned(),
                )
            })
            .collect::<Vec<_>>()
            .join(" ");
        let (text, has_link) = links(text);
        DisplayResponse {
            text,
            mentioned_users,
            has_link,
        }
    }
}

fn links(text: String) -> (String, bool) {
    let mut output = None;
    for matched in LINK.find_iter(&text) {
        let source = matched.as_str();
        let body = &source[1..source.len() - 1];
        let replacement = match body.split_once('|') {
            Some((address, label)) => Cow::Owned(format!("[{label}]({address})")),
            None => Cow::Borrowed(body),
        };
        output = Some(
            output
                .as_deref()
                .unwrap_or(text.as_str())
                .replace(source, &replacement),
        );
    }
    let mut has_link = output.is_some();
    let text = output.unwrap_or(text);
    let mut output = None;
    for matched in MAILTO.captures_iter(&text) {
        has_link = true;
        output = Some(
            output
                .as_deref()
                .unwrap_or(text.as_str())
                .replace(&matched[0], &matched[1]),
        );
    }
    (output.unwrap_or(text), has_link)
}
