use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};
use tokio_postgres::{Error, Row, Transaction, error::SqlState};

use super::{
    scheduled_recipients::{copied_set_order, set_order, stable_copied_set_order},
    user_create_profile::AccountRole,
};
use crate::stream_color::pick_colors;

struct Channel {
    id: i32,
    recipient: i32,
    web_public: bool,
    include_history: bool,
    push_notifications: Option<bool>,
}

pub(super) struct DefaultChannels {
    channels: Vec<Channel>,
    enrolling_guest: bool,
}
type ChannelNotifications = Vec<(Vec<i32>, Vec<Value>)>;

impl DefaultChannels {
    pub(super) fn recipient_ids(&self) -> Vec<i32> {
        self.channels
            .iter()
            .map(|channel| channel.recipient)
            .collect()
    }

    pub(super) fn history_recipient_ids(&self) -> Vec<i32> {
        self.channels
            .iter()
            .filter(|channel| channel.include_history)
            .map(|channel| channel.recipient)
            .collect()
    }

    pub(super) async fn load(
        tx: &Transaction<'_>,
        realm: i32,
        role: AccountRole,
    ) -> Result<Option<Self>, Error> {
        let rows = match tx
            .query(
                "SELECT s.id::integer, r.id, s.is_web_public, s.default_push_notifications,
                        NOT s.invite_only AND NOT s.deactivated AND r.id IS NOT NULL,
                        (SELECT count(*) FROM zulip.zerver_defaultstream WHERE realm_id=$1),
                        s.is_web_public OR s.history_public_to_subscribers
                 FROM zulip.zerver_defaultstream d
                 JOIN zulip.zerver_stream s ON s.id=d.stream_id AND s.realm_id=d.realm_id
                 LEFT JOIN zulip.zerver_recipient r ON r.id=s.recipient_id AND r.type=2 AND r.type_id=s.id
                 WHERE d.realm_id=$1 AND EXISTS (SELECT 1 FROM zulip.zerver_userprofile
                       WHERE realm_id=$1 AND is_active AND role<>600)
                 ORDER BY s.id FOR NO KEY UPDATE OF s NOWAIT",
                &[&realm],
            )
            .await
        {
            Ok(rows) => rows,
            Err(error) if error.code() == Some(&SqlState::LOCK_NOT_AVAILABLE) => return Ok(None),
            Err(error) => return Err(error),
        };
        if rows.is_empty() {
            return Ok(None);
        }
        Self::from_rows(&rows, role)
    }

    pub(super) async fn load_for_signup(
        tx: &Transaction<'_>,
        realm: i32,
        role: AccountRole,
        signup: i64,
        include_defaults: bool,
    ) -> Result<Option<Self>, Error> {
        let rows = match tx.query(
            "WITH chosen AS MATERIALIZED (
                SELECT stream_id FROM zulip.zerver_defaultstream WHERE realm_id=$1 AND $3
                UNION SELECT stream_id FROM zulip.zerver_preregistrationuser_streams
                    WHERE preregistrationuser_id=$2
             )
             SELECT s.id::integer, r.id, s.is_web_public, s.default_push_notifications,
                    NOT s.invite_only AND NOT s.deactivated AND r.id IS NOT NULL,
                    (SELECT count(*) FROM chosen), s.is_web_public OR s.history_public_to_subscribers
             FROM chosen c JOIN zulip.zerver_stream s ON s.id=c.stream_id AND s.realm_id=$1
             LEFT JOIN zulip.zerver_recipient r ON r.id=s.recipient_id AND r.type=2 AND r.type_id=s.id
             ORDER BY s.id FOR NO KEY UPDATE OF s NOWAIT",
            &[&realm, &signup, &include_defaults],
        ).await {
            Ok(rows) => rows,
            Err(error) if error.code() == Some(&SqlState::LOCK_NOT_AVAILABLE) => return Ok(None),
            Err(error) => return Err(error),
        };
        Self::from_rows(&rows, role)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.channels.is_empty()
    }

    fn from_rows(rows: &[Row], role: AccountRole) -> Result<Option<Self>, Error> {
        let enrolling_guest = role == AccountRole::Guest;
        let Some(first) = rows.first() else {
            return Ok(Some(Self {
                channels: Vec::new(),
                enrolling_guest,
            }));
        };
        if first.try_get::<_, i64>(5)? != rows.len() as i64 {
            return Ok(None);
        }
        let mut channels = Vec::with_capacity(rows.len());
        for row in rows {
            if !row.try_get::<_, bool>(4)? {
                return Ok(None);
            }
            channels.push(Channel {
                id: row.try_get(0)?,
                recipient: row.try_get(1)?,
                web_public: row.try_get(2)?,
                include_history: !enrolling_guest || row.try_get(6)?,
                push_notifications: row.try_get::<_, bool>(3)?.then_some(true),
            });
        }

        // Django iterates a copy of the recipient set created from the default
        // channel set. Prefer the order independent of the unordered SQL read.
        let recipients: Vec<_> = channels.iter().map(|channel| channel.recipient).collect();
        let order = if let Some(stable) = stable_copied_set_order(&recipients) {
            stable
        } else {
            let stream_ids: Vec<_> = channels.iter().map(|channel| channel.id).collect();
            let Some(stream_order) = stable_copied_set_order(&stream_ids) else {
                return Ok(None);
            };
            let by_id: HashMap<_, _> = channels.iter().map(|c| (c.id, c.recipient)).collect();
            let ordered_inputs: Vec<_> = stream_order.iter().map(|id| by_id[id]).collect();
            copied_set_order(&ordered_inputs)
        };
        let mut by_recipient: HashMap<_, _> =
            channels.into_iter().map(|c| (c.recipient, c)).collect();
        let ordered = order
            .iter()
            .filter_map(|id| by_recipient.remove(id))
            .collect::<Vec<_>>();
        Ok((ordered.len() == recipients.len()).then_some(Self {
            channels: ordered,
            enrolling_guest,
        }))
    }

    pub(super) async fn subscribe(
        &self,
        tx: &Transaction<'_>,
        realm: i32,
        user: i32,
        referrer: Option<i32>,
        subscribed_guest_profile: Option<Value>,
        guest_peer_profiles: Vec<Value>,
    ) -> Result<ChannelNotifications, Error> {
        let recipients = self.recipient_ids();
        let streams: Vec<_> = self.channels.iter().map(|channel| channel.id).collect();
        let pushes: Vec<_> = self
            .channels
            .iter()
            .map(|channel| channel.push_notifications)
            .collect();
        let defaults = HashMap::new();
        let colors: HashMap<_, _> = pick_colors(
            &HashSet::new(),
            &defaults,
            recipients.iter().copied().map(i64::from).collect(),
        )
        .into_iter()
        .collect();
        let colors: Vec<_> = recipients
            .iter()
            .map(|id| colors[&i64::from(*id)])
            .collect();
        tx.execute(
            "INSERT INTO zulip.zerver_subscription
                (user_profile_id, recipient_id, active, is_user_active, is_muted, color, pin_to_top, push_notifications)
             SELECT $1, recipient, true, true, false, color, false, push
             FROM unnest($2::integer[], $3::text[], $4::boolean[])
                  WITH ORDINALITY AS channels(recipient, color, push, position)
             ORDER BY position",
            &[&user, &recipients, &colors, &pushes],
        )
        .await?;
        tx.execute(
            "UPDATE zulip.zerver_stream SET subscriber_count=subscriber_count+1 WHERE id=ANY($1::integer[])",
            &[&streams],
        )
        .await?;
        tx.execute(
            "WITH audit AS MATERIALIZED (
                SELECT clock_timestamp() AS event_time,
                       COALESCE((SELECT max(id) FROM zulip.zerver_message), -1) AS last_message
             )
             INSERT INTO zulip.zerver_realmauditlog
                (realm_id, event_type, event_time, event_last_message_id, extra_data, backfilled, modified_user_id, modified_stream_id, acting_user_id)
             SELECT $1, 301, event_time, last_message, '{}'::jsonb, false, $2, stream, $4
             FROM unnest($3::integer[]) WITH ORDINALITY AS channels(stream, position)
             CROSS JOIN audit
             ORDER BY position",
            &[&realm, &user, &streams, &referrer],
        )
        .await?;

        let mut events = Vec::new();
        if let Some(profile) = subscribed_guest_profile {
            // The account has no earlier subscriptions. Only active guests
            // sharing one of the newly joined channels gain profile access.
            let guests = tx
                .query(
                    "SELECT DISTINCT u.id FROM zulip.zerver_subscription s
                     JOIN zulip.zerver_userprofile u ON u.id=s.user_profile_id
                     WHERE s.recipient_id=ANY($1::integer[]) AND s.active AND s.is_user_active
                       AND u.realm_id=$2 AND u.is_active AND u.role=$3 AND u.id<>$4
                     ORDER BY u.id",
                    &[&recipients, &realm, &AccountRole::Guest.id(), &user],
                )
                .await?
                .iter()
                .map(|row| row.try_get(0))
                .collect::<Result<Vec<_>, _>>()?;
            if !guests.is_empty() {
                events.push((guests, vec![profile]));
            }
        }
        if !guest_peer_profiles.is_empty() {
            events.push((vec![user], guest_peer_profiles));
        }
        events.extend(self.peer_events(tx, realm, user, &streams).await?);
        Ok(events)
    }

    async fn peer_events(
        &self,
        tx: &Transaction<'_>,
        realm: i32,
        user: i32,
        streams: &[i32],
    ) -> Result<ChannelNotifications, Error> {
        let mut all = Vec::new();
        let mut non_guests = Vec::new();
        for row in tx
            .query(
                "SELECT id, role<>600 FROM zulip.zerver_userprofile
             WHERE realm_id=$1 AND is_active AND id<>$2 ORDER BY id",
                &[&realm, &user],
            )
            .await?
        {
            let id = row.try_get(0)?;
            all.push(id);
            if row.try_get(1)? {
                non_guests.push(id);
            }
        }
        let ordinary_recipients: Vec<_> = self
            .channels
            .iter()
            .filter(|c| !c.web_public)
            .map(|c| c.recipient)
            .collect();
        let mut extras: HashMap<i32, Vec<i32>> = HashMap::new();
        for row in tx
            .query(
                "SELECT recipient_id, user_profile_id FROM zulip.zerver_subscription
             WHERE recipient_id=ANY($1::integer[]) AND active AND is_user_active
               AND user_profile_id<>$2 AND NOT (user_profile_id=ANY($3::integer[]))",
                &[&ordinary_recipients, &user, &non_guests],
            )
            .await?
        {
            extras
                .entry(row.try_get(0)?)
                .or_default()
                .push(row.try_get(1)?);
        }
        let by_id: HashMap<_, _> = self
            .channels
            .iter()
            .map(|channel| (channel.id, channel))
            .collect();
        let event = |ids: &[i32]| json!({"type":"subscription", "op":"peer_add", "user_ids":[user], "stream_ids":ids});
        let mut events = Vec::new();
        let mut web_public = Vec::new();
        let mut ordinary = Vec::new();
        for id in set_order(streams) {
            let channel = by_id[&id];
            if channel.web_public {
                web_public.push(id);
            } else {
                let mut peers = extras.remove(&channel.recipient).unwrap_or_default();
                // Django chooses individual events before excluding the new
                // subscriber, who counts as a guest for this grouping.
                if self.enrolling_guest || !peers.is_empty() {
                    peers.extend(&non_guests);
                    peers.sort_unstable();
                    events.push((peers, vec![event(&[id])]));
                } else {
                    ordinary.push(id);
                }
            }
        }
        if !web_public.is_empty() {
            web_public.sort_unstable();
            events.push((all, vec![event(&web_public)]));
        }
        if !ordinary.is_empty() {
            ordinary.sort_unstable();
            events.push((non_guests, vec![event(&ordinary)]));
        }
        Ok(events)
    }
}
