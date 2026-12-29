use std::fmt::Write;

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use tokio_postgres::{Error, Transaction};

use super::{form::Form, scheduled_permissions::channel_groups};

pub(super) const PATH: &str = "/api/v1/streams/{id}/email_address";
pub(super) const SESSION_PATH: &str = "/json/streams/{id}/email_address";
pub(super) const FIELDS: &[&str] = &["client", "sender_id"];

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChannelEmailConfig {
    pub(super) pattern: String,
    pub(super) gateway: String,
}

impl ChannelEmailConfig {
    pub(super) fn validate(&self) -> Result<(), &'static str> {
        let gateway = self.gateway.trim();
        let valid_gateway = gateway.is_ascii()
            && gateway
                .split_once('@')
                .is_some_and(|(local, host)| !local.is_empty() && !host.is_empty())
            && !gateway
                .bytes()
                .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control());
        let valid_pattern = self.pattern.split_once('@').is_some_and(|(local, host)| {
            !host.is_empty()
                && !host.contains(['@', '%'])
                && local
                    .split_once("%s")
                    .is_some_and(|(prefix, suffix)| !prefix.contains('%') && !suffix.contains('%'))
        }) && self.pattern.bytes().all(|byte| byte.is_ascii_graphic());
        if !valid_gateway || (!self.pattern.is_empty() && !valid_pattern) {
            return Err("Invalid channel email gateway configuration");
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub(super) struct Request {
    channel: i64,
    sender: Option<i32>,
}

impl Request {
    pub fn from_query(channel: i64, form: &Form) -> Option<Self> {
        let sender = match form.value("sender_id") {
            Some(sender) => {
                let sender = serde_json::from_str::<i32>(sender).ok()?;
                if sender < 0 {
                    return None;
                }
                Some(sender)
            }
            None => None,
        };
        Some(Self { channel, sender })
    }

    pub async fn prepare<'tx>(
        self,
        tx: Transaction<'tx>,
        config: &ChannelEmailConfig,
        actor: i32,
        realm: i32,
    ) -> Result<Option<Prepared<'tx>>, Error> {
        let Some(channel) = tx
            .query_opt(
                "SELECT s.name, s.can_send_message_group_id, u.role,
                    EXISTS (SELECT 1 FROM zulip.zerver_namedusergroup permission
                      WHERE permission.usergroup_ptr_id = s.can_send_message_group_id
                        AND permission.realm_id = r.id AND permission.is_system_group
                        AND permission.name = 'role:everyone') AS everyone
             FROM zulip.zerver_stream s
             JOIN zulip.zerver_realm r ON r.id = s.realm_id
             JOIN zulip.zerver_userprofile u ON u.realm_id = r.id AND u.id = $1
             WHERE s.id = $3 AND r.id = $2 AND NOT s.deactivated AND NOT r.deactivated
               AND u.is_active AND NOT u.is_bot AND NOT u.is_mirror_dummy
               AND (s.is_web_public OR (NOT s.invite_only AND u.role <> 600) OR EXISTS (
                   SELECT 1 FROM zulip.zerver_subscription sub WHERE sub.recipient_id = s.recipient_id
                     AND sub.user_profile_id = u.id AND sub.active
               ))",
                &[&actor, &realm, &self.channel],
            )
            .await?
        else {
            return Ok(None);
        };
        if !channel.try_get::<_, bool>("everyone")?
            && !channel_groups(&tx, actor)
                .await?
                .contains(&channel.try_get("can_send_message_group_id")?)
        {
            return Ok(None);
        }
        let name: &str = channel.try_get("name")?;
        if !name.is_ascii() {
            return Ok(None);
        }
        let gateways = tx
            .query(
                "SELECT id, is_active, is_bot FROM zulip.zerver_userprofile
             WHERE upper(email) = upper($1::text) LIMIT 2",
                &[&config.gateway.trim()],
            )
            .await?;
        let [gateway] = gateways.as_slice() else {
            return Ok(None);
        };
        if !gateway.try_get::<_, bool>("is_active")? || !gateway.try_get::<_, bool>("is_bot")? {
            return Ok(None);
        }
        let gateway: i32 = gateway.try_get(0)?;
        let sender = self.sender.unwrap_or(gateway);
        if sender != actor && sender != gateway {
            let role: i16 = channel.try_get("role")?;
            let can_manage: bool = tx.query_one(
                "SELECT EXISTS(SELECT 1 FROM zulip.zerver_userprofile bot WHERE bot.id = $1
                   AND bot.realm_id = $2 AND bot.is_bot AND ($4 IN (100, 200) OR bot.bot_owner_id = $3)
                   AND (NOT bot.can_create_users OR $4 = 100))",
                &[&sender, &realm, &actor, &i32::from(role)],
            ).await?.try_get(0)?;
            if !can_manage {
                return Ok(None);
            }
        }
        Ok(Some(Prepared {
            tx,
            channel: self.channel,
            actor,
            sender,
            realm,
            slug: channel_slug(name),
            pattern: config.pattern.clone(),
        }))
    }
}

fn channel_slug(name: &str) -> String {
    let mut slug = String::new();
    let mut separator = false;
    for ch in name.bytes() {
        if ch.is_ascii_alphanumeric() || ch == b'_' {
            if separator {
                slug.push('-');
            }
            slug.push(char::from(ch.to_ascii_lowercase()));
            separator = false;
        } else {
            separator = true;
        }
    }
    if separator {
        slug.push('-');
    }
    if slug.starts_with(['-', '_']) || slug.ends_with(['-', '_']) {
        return String::new();
    }
    slug
}

pub(super) struct Prepared<'a> {
    tx: Transaction<'a>,
    channel: i64,
    actor: i32,
    sender: i32,
    realm: i32,
    slug: String,
    pattern: String,
}

impl Prepared<'_> {
    pub async fn email(self) -> Result<Option<String>, Error> {
        let mut token: Option<String> = None;
        for _ in 0..3 {
            let row = self
                .tx
                .query_opt(
                    "SELECT email_token FROM zulip.zerver_channelemailaddress
                 WHERE channel_id = $1 AND creator_id = $2 AND sender_id = $3 AND realm_id = $4",
                    &[&self.channel, &self.actor, &self.sender, &self.realm],
                )
                .await?;
            if let Some(row) = row {
                token = Some(row.try_get(0)?);
                break;
            }
            let mut candidate = String::with_capacity(32);
            for octet in rand::random::<[u8; 16]>() {
                write!(candidate, "{octet:02x}").expect("writing to String succeeds");
            }
            let row = self.tx.query_opt(
                "INSERT INTO zulip.zerver_channelemailaddress
                 (channel_id, creator_id, sender_id, realm_id, date_created, email_token, deactivated)
                 VALUES ($1, $2, $3, $4, clock_timestamp(), $5, false)
                 ON CONFLICT DO NOTHING RETURNING email_token",
                &[&self.channel, &self.actor, &self.sender, &self.realm, &candidate],
            ).await?;
            if let Some(row) = row {
                token = Some(row.try_get(0)?);
                break;
            }
            // Look for a concurrent creator in the next READ COMMITTED snapshot.
        }
        let Some(token) = token else { return Ok(None) };
        let encoded = if self.slug.is_empty() {
            format!("{token}.show-sender")
        } else {
            format!("{}.{token}.show-sender", self.slug)
        };
        self.tx.commit().await?;
        Ok(Some(self.pattern.replacen("%s", &encoded, 1)))
    }
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_channel_email_web"
    } else {
        "@zulip_django_channel_email_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}
