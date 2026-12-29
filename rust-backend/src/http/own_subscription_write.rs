use std::collections::{HashMap, HashSet};

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_postgres::{Transaction, error::SqlState};

use crate::{draft_text::is_python_whitespace, stream_color::pick_colors};

use super::{
    channel_details,
    form::Form,
    own_profile::ProfileReadRehearsal,
    peer_profile_card::ReadError,
    realm_write::RealmWrite,
    user_directory::{self, DirectorySelection},
};

const JOIN_FIELDS: &[&str] = &[
    "client",
    "subscriptions",
    "principals",
    "announce",
    "authorization_errors_fatal",
    "send_new_subscription_messages",
];
const LEAVE_FIELDS: &[&str] = &[
    "client",
    "subscriptions",
    "principals",
    "send_messages_to_removed_subscribers",
];
const CREATION_FIELDS: &[&str] = &[
    "can_add_subscribers_group",
    "can_delete_any_message_group",
    "can_delete_own_message_group",
    "can_administer_channel_group",
    "can_create_topic_group",
    "can_move_messages_out_of_channel_group",
    "can_move_messages_within_channel_group",
    "can_remove_subscribers_group",
    "can_resolve_topics_group",
    "can_send_message_group",
    "can_subscribe_group",
    "default_push_notifications",
    "folder_id",
    "history_public_to_subscribers",
    "invite_only",
    "is_default_stream",
    "is_web_public",
    "message_retention_days",
    "topics_policy",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RequestedChannel {
    name: String,
    color: Option<String>,
}

pub(super) struct Change {
    name: String,
    join: bool,
    color: Option<String>,
    report_notifications: bool,
}

pub(super) struct Prepared<'a> {
    pub transaction: Transaction<'a>,
    pub payload: Value,
    pub actions: Vec<Action>,
}

pub(super) enum Action {
    Event {
        recipients: Vec<i32>,
        payload: Value,
    },
    MarkRead(i32),
}

impl Change {
    pub fn from_form(form: &Form, join: bool) -> Option<Self> {
        if form.value("method").is_some() {
            return None;
        }
        if let Some(raw) = form.value("principals")
            && !serde_json::from_str::<Vec<Value>>(raw).ok()?.is_empty()
        {
            return None;
        }
        let requested = form.value("subscriptions")?;
        let (name, color, report_notifications) = if join {
            if CREATION_FIELDS
                .iter()
                .any(|field| form.value(field).is_some())
            {
                return None;
            }
            form.json_bool("announce").ok()?;
            if form.json_bool("authorization_errors_fatal").ok()? == Some(false) {
                return None;
            }
            let [channel]: [RequestedChannel; 1] = serde_json::from_str(requested).ok()?;
            if channel.color.as_ref().is_some_and(|color| {
                !(4..=7).contains(&color.len())
                    || !color.starts_with('#')
                    || !color[1..].bytes().all(|ch| ch.is_ascii_hexdigit())
            }) {
                return None;
            }
            (
                channel.name,
                channel.color,
                form.json_bool("send_new_subscription_messages")
                    .ok()?
                    .unwrap_or(true),
            )
        } else {
            let [name]: [String; 1] = serde_json::from_str(requested).ok()?;
            (
                name,
                None,
                form.json_bool("send_messages_to_removed_subscribers")
                    .ok()?
                    .unwrap_or(true),
            )
        };
        let name = name.trim_matches(is_python_whitespace);
        if name.is_empty() || name.contains('\0') {
            return None;
        }
        Some(Self {
            name: name.to_owned(),
            join,
            color,
            report_notifications,
        })
    }

    pub fn is_join(&self) -> bool {
        self.join
    }

    pub fn fields(&self) -> &'static [&'static str] {
        if self.join { JOIN_FIELDS } else { LEAVE_FIELDS }
    }

    pub async fn prepare<'tx>(
        &self,
        transaction: Transaction<'tx>,
        realm: i32,
        actor: i32,
        max_notification_users: usize,
        profile: Option<&ProfileReadRehearsal>,
    ) -> Result<Option<Prepared<'tx>>, Box<dyn std::error::Error + Send + Sync>> {
        let write = RealmWrite::lock(transaction, actor, realm).await?;
        if !write.has_actor() {
            return Ok(None);
        }
        let tx = &write.transaction;
        let channel = match tx.query_opt(
            "SELECT c.id, c.recipient_id, c.name, c.is_web_public, c.default_push_notifications, c.subscriber_count,
                    permission.name AS directory_policy
             FROM zulip.zerver_stream c
             JOIN zulip.zerver_realm r ON r.id=c.realm_id
             JOIN zulip.zerver_userprofile u ON u.id=$3 AND u.realm_id=r.id AND u.role<>600 AND NOT u.is_bot
             JOIN zulip.zerver_recipient recipient ON recipient.id=c.recipient_id AND recipient.type=2
             LEFT JOIN zulip.zerver_namedusergroup permission
               ON permission.usergroup_ptr_id=r.can_access_all_users_group_id
                 AND permission.realm_id=r.id AND permission.is_system_group
                 AND permission.name IN ('role:everyone', 'role:members')
             WHERE c.realm_id=$1 AND upper(c.name::text)=upper($2::text) AND NOT c.invite_only AND NOT c.deactivated
             FOR NO KEY UPDATE OF c NOWAIT",
            &[&realm, &self.name, &actor],
        ).await {
            Ok(row) => row,
            Err(error) if error.code() == Some(&SqlState::LOCK_NOT_AVAILABLE) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let Some(channel) = channel else {
            return Ok(None);
        };
        let stream: i64 = channel.try_get("id")?;
        let recipient: i32 = channel.try_get("recipient_id")?;
        let name: &str = channel.try_get("name")?;
        let existing = match tx
            .query_opt(
                "SELECT id, active, is_user_active FROM zulip.zerver_subscription
             WHERE recipient_id=$1 AND user_profile_id=$2 FOR UPDATE NOWAIT",
                &[&recipient, &actor],
            )
            .await
        {
            Ok(row) => row,
            Err(error) if error.code() == Some(&SqlState::LOCK_NOT_AVAILABLE) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let active = existing
            .as_ref()
            .map(|row| row.try_get::<_, bool>("active"))
            .transpose()?
            .unwrap_or(false);
        if let Some(row) = &existing
            && !row.try_get::<_, bool>("is_user_active")?
        {
            return Ok(None);
        }
        let changed = self.join != active;
        let directory_policy: Option<&str> = channel.try_get("directory_policy")?;
        let mut visibility_guests = Vec::new();
        if changed && directory_policy != Some("role:everyone") {
            // Keep the recipients' roles stable while projecting the guest view.
            visibility_guests = tx
                .query(
                    "SELECT guest.id FROM zulip.zerver_subscription guest_sub
                     JOIN zulip.zerver_userprofile guest ON guest.id=guest_sub.user_profile_id
                     WHERE guest_sub.recipient_id=$1 AND guest_sub.active AND guest_sub.is_user_active
                       AND guest.realm_id=$2 AND guest.is_active AND guest.role=600
                       AND NOT EXISTS (
                           SELECT 1 FROM zulip.zerver_subscription actor_sub
                           JOIN zulip.zerver_recipient shared ON shared.id=actor_sub.recipient_id
                           JOIN zulip.zerver_subscription other_guest_sub ON other_guest_sub.recipient_id=shared.id
                           WHERE actor_sub.user_profile_id=$3 AND actor_sub.active
                             AND shared.id<>$1 AND shared.type IN (2, 3)
                             AND other_guest_sub.user_profile_id=guest.id
                             AND other_guest_sub.active AND other_guest_sub.is_user_active
                       )
                     ORDER BY guest.id FOR SHARE OF guest",
                    &[&recipient, &realm, &actor],
                )
                .await?
                .iter()
                .map(|row| row.try_get(0))
                .collect::<Result<Vec<i32>, _>>()?;
        }
        if !visibility_guests.is_empty() && directory_policy != Some("role:members") {
            return Ok(None);
        }
        let subscriber_count: i32 = channel.try_get("subscriber_count")?;
        if changed && !self.join && subscriber_count < 1 {
            return Ok(None);
        }
        let mut actions = Vec::new();
        let mut payload = if self.join {
            json!({
                "subscribed": if changed { json!({(actor.to_string()):[name]}) } else { json!({}) },
                "already_subscribed": if active { json!({(actor.to_string()):[name]}) } else { json!({}) },
            })
        } else {
            json!({"removed": if changed { vec![name] } else { vec![] },
                   "not_removed": if active { vec![] } else { vec![name] }})
        };
        if self.report_notifications {
            if self.join {
                payload["new_subscription_messages_sent"] =
                    json!(usize::from(changed) <= max_notification_users);
            } else {
                payload["messages_sent_to_removed_subscribers"] = json!(false);
            }
        }
        if !changed {
            return Ok(Some(Prepared {
                transaction: write.transaction,
                payload,
                actions,
            }));
        }
        let event_type: i16 = if let Some(row) = existing {
            let id: i64 = row.try_get("id")?;
            tx.execute(
                "UPDATE zulip.zerver_subscription SET active=$2 WHERE id=$1",
                &[&id, &self.join],
            )
            .await?;
            if self.join { 302 } else { 303 }
        } else {
            let used = tx
                .query(
                    "SELECT DISTINCT sub.color FROM zulip.zerver_subscription sub
                 JOIN zulip.zerver_recipient r ON r.id=sub.recipient_id AND r.type=2
                 WHERE sub.user_profile_id=$1",
                    &[&actor],
                )
                .await?
                .iter()
                .map(|row| row.try_get(0))
                .collect::<Result<HashSet<String>, _>>()?;
            let colors: HashMap<_, _> = self
                .color
                .as_ref()
                .map(|color| (i64::from(recipient), color.clone()))
                .into_iter()
                .collect();
            let chosen = pick_colors(&used, &colors, vec![i64::from(recipient)])[0].1;
            let push = channel
                .try_get::<_, bool>("default_push_notifications")?
                .then_some(true);
            tx.execute(
                "INSERT INTO zulip.zerver_subscription
                    (user_profile_id, recipient_id, active, is_user_active, is_muted, color, pin_to_top, push_notifications)
                 VALUES ($1, $2, true, true, false, $3, false, $4)",
                &[&actor, &recipient, &chosen, &push],
            ).await?;
            301
        };
        let delta: i32 = if self.join { 1 } else { -1 };
        tx.execute(
            "UPDATE zulip.zerver_stream SET subscriber_count=subscriber_count+$2 WHERE id=$1",
            &[&stream, &delta],
        )
        .await?;
        tx.execute(
            "INSERT INTO zulip.zerver_realmauditlog
                (realm_id, acting_user_id, event_type, event_time, event_last_message_id, extra_data, backfilled, modified_user_id, modified_stream_id)
             VALUES ($1, $2, $3, clock_timestamp(), COALESCE((SELECT max(id) FROM zulip.zerver_message), -1), '{}'::jsonb, false, $2, $4)",
            &[&realm, &actor, &event_type, &stream],
        ).await?;
        let visibility_event = if visibility_guests.is_empty() {
            None
        } else {
            let payload = if self.join {
                let Some(profile) = profile else {
                    return Ok(None);
                };
                // Every recipient is an active guest and gains the same access
                // to this non-guest's profile through the new subscription.
                let cards = match user_directory::read_directory(
                    tx,
                    DirectorySelection {
                        actor: Some(visibility_guests[0]),
                        realm,
                        ids: Some(&[actor]),
                        partial: false,
                        server_public_streams: false,
                        include_fields: false,
                        client_gravatar: false,
                    },
                    profile,
                )
                .await
                {
                    Ok(Some(cards)) => cards,
                    Err(ReadError::Database(error)) => return Err(error.into()),
                    _ => return Ok(None),
                };
                let Some(mut person) = cards.into_iter().next() else {
                    return Ok(None);
                };
                person.profile_data = Some(Default::default());
                json!({"type":"realm_user", "op":"add", "person":person, "inaccessible_user":false})
            } else {
                json!({"type":"realm_user", "op":"remove",
                       "person":{"user_id":actor,"full_name":"Unknown user"}})
            };
            Some(Action::Event {
                recipients: visibility_guests,
                payload,
            })
        };
        let mut peers = Vec::new();
        let public: bool = channel.try_get("is_web_public")?;
        for row in tx.query(
            "SELECT u.id FROM zulip.zerver_userprofile u WHERE u.realm_id=$1 AND u.is_active AND u.id<>$2
               AND ($3 OR u.role<>600 OR EXISTS(
                   SELECT 1 FROM zulip.zerver_subscription s WHERE s.user_profile_id=u.id AND s.active AND s.is_user_active AND s.recipient_id=$4
               )) ORDER BY u.id",
            &[&realm, &actor, &public, &recipient],
        ).await? {
            peers.push(row.try_get(0)?);
        }
        let peer_event = Action::Event {
            recipients: peers,
            payload: json!({"type":"subscription", "op":if self.join {"peer_add"} else {"peer_remove"},
                           "user_ids":[actor], "stream_ids":[stream]}),
        };
        if self.join {
            let Some(mut subscription) =
                channel_details::load_subscription_event(tx, actor, realm, stream).await?
            else {
                return Ok(None);
            };
            // Django builds the event from the channel loaded before the count update.
            subscription["subscriber_count"] = subscriber_count.into();
            actions.push(Action::Event {
                recipients: vec![actor],
                payload: json!({"type":"subscription", "op":"add", "subscriptions":[subscription]}),
            });
            actions.extend(visibility_event);
            actions.push(peer_event);
        } else {
            actions.push(peer_event);
            actions.push(Action::Event { recipients: vec![actor], payload: json!({"type":"subscription", "op":"remove", "subscriptions":[{"name":name,"stream_id":stream}]}) });
            actions.extend(visibility_event);
            actions.push(Action::MarkRead(recipient));
        }
        Ok(Some(Prepared {
            transaction: write.transaction,
            payload,
            actions,
        }))
    }
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let target = if browser {
        "@zulip_django_own_subscription_web"
    } else {
        "@zulip_django_own_subscription_api"
    };
    (StatusCode::NOT_IMPLEMENTED, [("x-accel-redirect", target)]).into_response()
}
