use std::{
    error::Error,
    path::Path,
    time::{Duration, SystemTime},
};

use tokio_postgres::Client;

use crate::{
    soft_reactivation_worker::{invalidate_profile, replay_missing},
    user_profile_cache::Manifest,
};

// Django compares the integer day count strictly against 28 days.
const INACTIVITY: Duration = Duration::from_secs(29 * 24 * 60 * 60);

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

pub(super) async fn reconcile(database: &mut Client, cache: &Path) -> Result<()> {
    let cache = Manifest::load(cache)?;
    let cutoff = SystemTime::now() - INACTIVITY;
    let candidates = database
        .query(
            "SELECT account.id FROM zulip.zerver_userprofile AS account
             JOIN zulip.zerver_useractivity AS activity ON activity.user_profile_id = account.id
             WHERE account.is_active AND NOT account.is_bot AND NOT account.long_term_idle
             GROUP BY account.id HAVING max(activity.last_visit) <= $1 ORDER BY account.id",
            &[&cutoff],
        )
        .await?;
    for row in candidates {
        let user = row.try_get(0)?;
        mark_idle(database, &cache, user, cutoff).await?;
    }

    let idle_users = database
        .query(
            "SELECT id FROM zulip.zerver_userprofile
         WHERE is_active AND NOT is_bot AND long_term_idle ORDER BY id",
            &[],
        )
        .await?;
    for row in idle_users {
        let user = row.try_get(0)?;
        if let Err(error) = replay_missing(database, user).await {
            eprintln!("Could not catch up soft-deactivated user {user}: {error}");
        }
    }
    Ok(())
}

async fn mark_idle(
    database: &mut Client,
    cache: &Manifest,
    user: i32,
    cutoff: SystemTime,
) -> Result<()> {
    let transaction = database.transaction().await?;
    let locked = transaction
        .query_opt(
            "SELECT id FROM zulip.zerver_userprofile
         WHERE id = $1 AND is_active AND NOT is_bot AND NOT long_term_idle FOR NO KEY UPDATE",
            &[&user],
        )
        .await?;
    if locked.is_none() {
        return Ok(());
    }
    // Recheck recent visits after locking the profile. Take the user's last
    // receipt as the watermark, with the site-wide message ID as a fallback.
    let changed = transaction
        .query_opt(
            "WITH last_seen AS (
             SELECT max(last_visit) AS at FROM zulip.zerver_useractivity WHERE user_profile_id = $1
         ), last_message AS (
             SELECT COALESCE(
                 (SELECT max(message_id) FROM zulip.zerver_usermessage WHERE user_profile_id = $1),
                 (SELECT max(id) FROM zulip.zerver_message)
             ) AS id
         )
         UPDATE zulip.zerver_userprofile AS account
         SET long_term_idle = true, last_active_message_id = last_message.id
         FROM last_seen, last_message
         WHERE account.id = $1 AND last_seen.at <= $2 AND last_message.id IS NOT NULL
         RETURNING account.realm_id",
            &[&user, &cutoff],
        )
        .await?;
    if let Some(row) = changed {
        let realm: i32 = row.try_get(0)?;
        transaction
            .execute(
                "INSERT INTO zulip.zerver_realmauditlog
                (realm_id, modified_user_id, event_type, event_time, backfilled, extra_data)
             VALUES ($1, $2, 121, clock_timestamp(), false, '{}'::jsonb)",
                &[&realm, &user],
            )
            .await?;
        invalidate_profile(&transaction, cache, user).await?;
        transaction.commit().await?;
        invalidate_profile(database, cache, user).await?;
    }
    Ok(())
}
