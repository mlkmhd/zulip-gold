//! The verified authenticated channel metadata predicate.

use tokio_postgres::{Error, Transaction};

pub(super) async fn recipients(
    tx: &Transaction<'_>,
    realm: i32,
    recipient: Option<i32>,
    private: bool,
    web_public: bool,
    permission_groups: &[i64],
) -> Result<Vec<i32>, Error> {
    tx.query(
        "WITH RECURSIVE visible_groups(id) AS (
             SELECT id FROM zulip.zerver_usergroup WHERE $3 AND id=ANY($5) AND realm_id=$1
             UNION SELECT relationship.subgroup_id FROM zulip.zerver_groupgroupmembership relationship
                   JOIN visible_groups ON visible_groups.id=relationship.supergroup_id
         )
         SELECT u.id FROM zulip.zerver_userprofile u WHERE u.realm_id=$1 AND u.is_active
             AND ($4 OR (NOT $3 AND u.role<>600) OR ($3 AND u.role IN (100,200))
                 OR EXISTS(SELECT 1 FROM zulip.zerver_subscription s WHERE s.user_profile_id=u.id AND s.active AND s.is_user_active AND s.recipient_id=$2)
                 OR (u.role<>600 AND EXISTS(SELECT 1 FROM zulip.zerver_usergroupmembership member
                                            JOIN visible_groups ON visible_groups.id=member.user_group_id
                                            WHERE member.user_profile_id=u.id)))
         ORDER BY u.id",
        &[&realm, &recipient, &private, &web_public, &permission_groups],
    )
    .await?
    .iter()
    .map(|row| row.try_get(0))
    .collect()
}

// These are exactly the three Django settings that grant channel metadata.
macro_rules! channel_metadata_group_match {
    () => {
        "EXISTS (
                   SELECT 1 FROM member_groups AS g WHERE g.id IN (
                       s.can_administer_channel_group_id,
                       s.can_add_subscribers_group_id,
                       s.can_subscribe_group_id
                   )
               )"
    };
}

pub(super) use channel_metadata_group_match;

// The caller still chooses the channel scope and archive behavior.
macro_rules! channel_metadata_visible {
    () => {
        concat!(
            "(s.is_web_public OR EXISTS (
               SELECT 1 FROM zulip.zerver_subscription AS own
               WHERE own.user_profile_id = actor.id AND own.recipient_id = s.recipient_id
                 AND own.active
           ) OR actor.role IN (100, 200) OR (
               actor.role <> 600 AND (NOT s.invite_only OR ",
            $crate::http::channel_metadata::channel_metadata_group_match!(),
            ")
           ))",
        )
    };
}

pub(super) use channel_metadata_visible;
