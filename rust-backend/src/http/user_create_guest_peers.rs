use serde_json::Value;
use tokio_postgres::{Error, Transaction, error::SqlState};

use super::{
    generated_avatar::GeneratedAvatars,
    own_profile_presentation::{DefaultAvatarPolicy, version_default_url},
    peer_profile_card::may_show_delivery_email,
    user_create_profile::{AccountRole, person_add_event},
};
use crate::draft_recipients::is_cross_realm_bot;

pub(super) async fn prepare_guest_peers(
    tx: &Transaction<'_>,
    realm: i32,
    recipients: &[i32],
    avatars: &DefaultAvatarPolicy<'_>,
    bot_emails: &std::collections::HashSet<String>,
    (native_profile, storage): (bool, Option<&GeneratedAvatars>),
) -> Result<Option<Vec<Value>>, Error> {
    let rows = match tx
        .query(
            "SELECT u.id, u.email::text, u.delivery_email::text, u.full_name,
                    u.avatar_source, u.avatar_version, u.role, u.email_address_visibility,
                    u.timezone, u.is_bot, u.is_active, u.is_imported_stub, u.is_deleted,
                    to_char(u.date_joined AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI') || '+00:00'
             FROM zulip.zerver_userprofile u
             WHERE u.realm_id=$1 AND EXISTS (SELECT 1 FROM zulip.zerver_subscription s
                WHERE s.user_profile_id=u.id AND s.recipient_id=ANY($2::integer[])
                  AND s.active AND s.is_user_active)
             ORDER BY u.id LIMIT 7 FOR SHARE OF u NOWAIT",
            &[&realm, &recipients],
        )
        .await
    {
        Ok(rows) => rows,
        Err(error) if error.code() == Some(&SqlState::LOCK_NOT_AVAILABLE) => return Ok(None),
        Err(error) => return Err(error),
    };
    // In this range CPython builds a fresh integer set when subtracting the
    // new guest's ID. Distinct home slots make that final order independent
    // of both the new ID and the order of the database rows.
    let mask = match rows.len() {
        0..=4 => 7,
        5..=6 => 31,
        _ => return Ok(None),
    };
    if tx.query_one(
        "SELECT EXISTS (SELECT 1 FROM zulip.zerver_subscription s
         JOIN zulip.zerver_userprofile u ON u.id=s.user_profile_id
         WHERE s.recipient_id=ANY($2::integer[]) AND s.active AND s.is_user_active AND u.realm_id<>$1)",
        &[&realm, &recipients],
    ).await?.try_get(0)? {
        return Ok(None);
    }

    let mut prepared = Vec::with_capacity(rows.len());
    for row in rows {
        let id: i32 = row.try_get(0)?;
        let delivery: &str = row.try_get(2)?;
        let Some(role) = AccountRole::from_id(row.try_get(6)?) else {
            return Ok(None);
        };
        let visibility: i16 = row.try_get(7)?;
        let source: &str = row.try_get(4)?;
        if !row.try_get::<_, &str>(8)?.is_empty()
            || row.try_get::<_, bool>(9)?
            || !row.try_get::<_, bool>(10)?
            || !matches!(visibility, 1..=5)
            || !delivery.is_ascii()
            || is_cross_realm_bot(delivery, bot_emails)
        {
            return Ok(None);
        }
        let version: i16 = row.try_get(5)?;
        let show_delivery = may_show_delivery_email(false, AccountRole::Guest.id(), visibility);
        let avatar = match source {
            "G" if native_profile && !show_delivery => avatars
                .default_avatar_uri
                .and_then(|uri| version_default_url(uri, version)),
            "G" => avatars.resolve(realm, version, delivery, str::to_lowercase, |_| None),
            "J" | "U" => storage.map(|storage| storage.url(id, realm, version)),
            _ => None,
        };
        let Some(avatar) = avatar else {
            return Ok(None);
        };
        let mut event = person_add_event(
            id,
            (row.try_get(1)?, delivery),
            row.try_get(3)?,
            (source, &avatar),
            row.try_get(13)?,
            role,
            None,
        );
        let person = &mut event["person"];
        person["avatar_version"] = version.into();
        person["is_imported_stub"] = row.try_get::<_, bool>(11)?.into();
        if row.try_get::<_, bool>(12)? {
            person["is_deleted"] = true.into();
        }
        if !show_delivery {
            person["delivery_email"] = Value::Null;
        }
        prepared.push((id & mask, event));
    }
    prepared.sort_unstable_by_key(|(slot, _)| *slot);
    if prepared.windows(2).any(|pair| pair[0].0 == pair[1].0) {
        return Ok(None);
    }
    Ok(Some(prepared.into_iter().map(|(_, event)| event).collect()))
}
