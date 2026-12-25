use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction, error::SqlState};

use crate::stream_color::STREAM_ASSIGNMENT_COLORS;

pub(super) struct DefaultChannel {
    id: i64,
    recipient: i32,
    web_public: bool,
    push_notifications: Option<bool>,
}

impl DefaultChannel {
    pub(super) async fn load(tx: &Transaction<'_>, realm: i32) -> Result<Option<Self>, Error> {
        let row = match tx
            .query_opt(
                "SELECT s.id, r.id, s.is_web_public, s.default_push_notifications
                 FROM zulip.zerver_defaultstream d
                 JOIN zulip.zerver_stream s ON s.id=d.stream_id AND s.realm_id=d.realm_id
                 JOIN zulip.zerver_recipient r ON r.id=s.recipient_id AND r.type=2 AND r.type_id=s.id
                 WHERE d.realm_id=$1 AND NOT s.invite_only AND NOT s.deactivated
                   AND NOT EXISTS (SELECT 1 FROM zulip.zerver_defaultstream other
                       WHERE other.realm_id=$1 AND other.id<>d.id)
                   AND EXISTS (SELECT 1 FROM zulip.zerver_userprofile
                       WHERE realm_id=$1 AND is_active AND role<>600)
                 FOR NO KEY UPDATE OF s NOWAIT",
                &[&realm],
            )
            .await
        {
            Ok(row) => row,
            Err(error) if error.code() == Some(&SqlState::LOCK_NOT_AVAILABLE) => return Ok(None),
            Err(error) => return Err(error),
        };
        row.map(|row| {
            Ok(Self {
                id: row.try_get(0)?,
                recipient: row.try_get(1)?,
                web_public: row.try_get(2)?,
                push_notifications: row.try_get::<_, bool>(3)?.then_some(true),
            })
        })
        .transpose()
    }

    pub(super) async fn subscribe(
        &self,
        tx: &Transaction<'_>,
        realm: i32,
        user: i32,
    ) -> Result<(Vec<i32>, Value), Error> {
        let color = STREAM_ASSIGNMENT_COLORS[0];
        tx.execute(
            "INSERT INTO zulip.zerver_subscription
                (user_profile_id, recipient_id, active, is_user_active, is_muted, color, pin_to_top, push_notifications)
             VALUES ($1, $2, true, true, false, $3, false, $4)",
            &[&user, &self.recipient, &color, &self.push_notifications],
        )
        .await?;
        tx.execute(
            "UPDATE zulip.zerver_stream SET subscriber_count=subscriber_count+1 WHERE id=$1",
            &[&self.id],
        )
        .await?;
        tx.execute(
            "INSERT INTO zulip.zerver_realmauditlog
                (realm_id, event_type, event_time, event_last_message_id, extra_data, backfilled, modified_user_id, modified_stream_id)
             VALUES ($1, 301, clock_timestamp(), COALESCE((SELECT max(id) FROM zulip.zerver_message), -1), '{}'::jsonb, false, $2, $3)",
            &[&realm, &user, &self.id],
        )
        .await?;

        // The limits and flags match add_new_user_history for an established
        // organization without tracked onboarding messages.
        const RECENT: i64 = 1000;
        const UNREAD: i64 = 20;
        const HISTORICAL: i64 = 1 << 10;
        const READ: i64 = 1;
        tx.execute(
            "WITH recent AS (
                SELECT id FROM zulip.zerver_message WHERE realm_id=$1 AND recipient_id=$2
                ORDER BY id DESC LIMIT $3
             ), missing AS (
                SELECT id, row_number() OVER (ORDER BY id DESC) AS recency FROM recent
                WHERE NOT EXISTS (SELECT 1 FROM zulip.zerver_usermessage delivered
                    WHERE delivered.user_profile_id=$4 AND delivered.message_id=recent.id)
             )
             INSERT INTO zulip.zerver_usermessage (user_profile_id, message_id, flags)
             SELECT $4, id, $5::bigint | CASE WHEN recency > $6 THEN $7::bigint ELSE 0 END
             FROM missing ORDER BY id",
            &[
                &realm,
                &self.recipient,
                &RECENT,
                &user,
                &HISTORICAL,
                &UNREAD,
                &READ,
            ],
        )
        .await?;

        let peers = tx
            .query(
                "SELECT id FROM zulip.zerver_userprofile WHERE realm_id=$1 AND is_active AND id<>$2
                   AND ($3 OR role<>600)
                 UNION
                 SELECT user_profile_id FROM zulip.zerver_subscription
                 WHERE NOT $3 AND recipient_id=$4 AND active AND is_user_active AND user_profile_id<>$2
                 ORDER BY 1",
                &[&realm, &user, &self.web_public, &self.recipient],
            )
            .await?
            .iter()
            .map(|row| row.try_get(0))
            .collect::<Result<Vec<_>, _>>()?;
        Ok((
            peers,
            json!({"type":"subscription", "op":"peer_add", "user_ids":[user], "stream_ids":[self.id]}),
        ))
    }
}
