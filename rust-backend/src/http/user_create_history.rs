use tokio_postgres::{Error, Transaction};

const RECENT: i64 = 1000;
const UNREAD: i64 = 20;
const HISTORICAL: i64 = 1 << 10;
const READ: i64 = 1;
const STARRED: i64 = 1 << 1;
const ONBOARDING_STARRED: i64 = 1 << 2;

#[derive(Default)]
pub(super) struct OnboardingHistory {
    messages: Vec<i32>,
    starred: Vec<bool>,
}

impl OnboardingHistory {
    pub(super) async fn load(tx: &Transaction<'_>, realm: i32) -> Result<Option<Self>, Error> {
        let mut history = Self::default();
        for row in tx
            .query(
                "SELECT o.message_id, o.flags & $2::bigint <> 0,
                        COALESCE(m.realm_id=$1 AND s.realm_id=$1 AND NOT s.invite_only, false)
                 FROM zulip.zerver_onboardingusermessage o
                 LEFT JOIN zulip.zerver_message m ON m.id=o.message_id
                 LEFT JOIN zulip.zerver_recipient r ON r.id=m.recipient_id AND r.type=2
                 LEFT JOIN zulip.zerver_stream s ON s.id=r.type_id AND s.recipient_id=r.id
                 WHERE o.realm_id=$1 ORDER BY o.message_id",
                &[&realm, &ONBOARDING_STARRED],
            )
            .await?
        {
            let id = row.try_get(0)?;
            if !row.try_get::<_, bool>(2)? || history.messages.last() == Some(&id) {
                return Ok(None);
            }
            history.messages.push(id);
            history.starred.push(row.try_get(1)?);
        }
        Ok(Some(history))
    }

    pub(super) fn has_tracked_messages(&self) -> bool {
        !self.messages.is_empty()
    }

    pub(super) async fn write(
        &self,
        tx: &Transaction<'_>,
        realm: i32,
        user: i32,
        recipients: &[i32],
    ) -> Result<(), Error> {
        if recipients.is_empty() && !self.has_tracked_messages() {
            return Ok(());
        }
        // Combine recent channel history and the vetted onboarding rows in
        // one insert, using the same snapshot as the welcome message.
        tx.execute(
            "WITH recent AS (
                SELECT id FROM zulip.zerver_message
                WHERE realm_id=$1 AND recipient_id=ANY($2::integer[])
                ORDER BY id DESC LIMIT $3
             ), tracked AS (
                SELECT * FROM unnest($8::integer[], $9::boolean[]) AS rows(id, starred)
             ), combined AS (
                SELECT id, tracked.id IS NOT NULL AS is_tracked, tracked.starred
                FROM recent FULL JOIN tracked USING (id)
             ), missing AS (
                SELECT *, row_number() OVER (ORDER BY id DESC) AS recency FROM combined
                WHERE NOT EXISTS (SELECT 1 FROM zulip.zerver_usermessage delivered
                    WHERE delivered.user_profile_id=$4 AND delivered.message_id=combined.id)
             )
             INSERT INTO zulip.zerver_usermessage (user_profile_id, message_id, flags)
             SELECT $4, id, $5::bigint
                | CASE WHEN starred THEN $10::bigint ELSE 0 END
                | CASE WHEN NOT is_tracked AND (cardinality($8)>0 OR recency>$6)
                    THEN $7::bigint ELSE 0 END
             FROM missing ORDER BY id",
            &[
                &realm,
                &recipients,
                &RECENT,
                &user,
                &HISTORICAL,
                &UNREAD,
                &READ,
                &self.messages,
                &self.starred,
                &STARRED,
            ],
        )
        .await?;
        Ok(())
    }
}
