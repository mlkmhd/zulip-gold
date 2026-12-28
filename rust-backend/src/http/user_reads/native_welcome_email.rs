//! Schedule welcome mail with the shared schema and handle its opt-out link.

use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio_postgres::Transaction;

use super::{NEVER_CACHE, UserReads, subdomain};
use crate::{http::invitation_write::confirmation_key, welcome_schedule::delay_days};

pub(in crate::http) const PATH: &str = "/accounts/unsubscribe/welcome/{key}";

type Error = Box<dyn std::error::Error + Send + Sync>;

pub(in crate::http) async fn enqueue(
    tx: &Transaction<'_>,
    user: i32,
    realm: i32,
    name: &str,
    origin: &str,
    administrator: bool,
) -> Result<(), Error> {
    let info = tx.query_one(
        "SELECT r.org_type, extract(isodow FROM u.date_joined AT TIME ZONE 'UTC')::smallint,
                NOT EXISTS (SELECT 1 FROM zulip.zerver_userprofile other
                WHERE upper(other.delivery_email::text)=upper(u.delivery_email::text) AND other.id<>u.id)
           FROM zulip.zerver_realm r JOIN zulip.zerver_userprofile u ON u.realm_id=r.id
          WHERE r.id=$1 AND u.id=$2",
        &[&realm, &user],
    ).await?;
    let guide = guide(info.try_get(0)?, administrator);
    let send_topics: bool = info.try_get(2)?;
    if guide.is_none() && !send_topics {
        return Ok(());
    }
    let weekday: i16 = info.try_get(1)?;
    let (topics_delay, guide_delay, _) =
        delay_days(u8::try_from(weekday)?).ok_or("invalid welcome email weekday")?;
    let key = confirmation_key();
    let confirmation = tx
        .execute(
            "INSERT INTO zulip.confirmation_confirmation
              (object_id,date_sent,confirmation_key,content_type_id,type,realm_id,expiry_date)
         SELECT $1,now(),$2,t.id,4,$3,NULL FROM zulip.django_content_type t
          WHERE t.app_label='zerver' AND t.model='userprofile'",
            &[&i64::from(user), &key, &realm],
        )
        .await?;
    if confirmation != 1 {
        return Err("could not create welcome unsubscribe link".into());
    }
    let link = format!("{origin}/accounts/unsubscribe/welcome/{key}");
    if send_topics {
        insert(
            tx,
            (user, realm),
            topics_delay,
            "zerver/emails/onboarding_zulip_topics",
            json!({
                "realm_name": name, "realm_url": origin, "unsubscribe_link": link,
                "move_messages_link": format!("{origin}/help/move-content-to-another-topic"),
                "rename_topics_link": format!("{origin}/help/rename-a-topic"),
                "move_channels_link": format!("{origin}/help/move-content-to-another-channel"),
            }),
        )
        .await?;
    }
    if let Some((organization, guide_url)) = guide {
        insert(
            tx,
            (user, realm),
            guide_delay,
            "zerver/emails/onboarding_zulip_guide",
            json!({
                "realm_name": name, "realm_url": origin, "unsubscribe_link": link,
                "organization_type": organization, "zulip_guide_link": guide_url,
            }),
        )
        .await?;
    }
    Ok(())
}

fn guide(org_type: i16, administrator: bool) -> Option<(&'static str, &'static str)> {
    match org_type {
        10 => Some(("business", "https://zulip.com/for/business/")),
        20 => Some(("opensource", "https://zulip.com/for/open-source/")),
        30 | 35 => Some(("education", "https://zulip.com/for/education/")),
        40 => Some(("research", "https://zulip.com/for/research/")),
        50 => Some(("event", "https://zulip.com/for/events/")),
        60 if administrator => Some(("nonprofit", "https://zulip.com/for/communities/")),
        90 if administrator => Some(("community", "https://zulip.com/for/communities/")),
        _ => None,
    }
}

async fn insert(
    tx: &Transaction<'_>,
    (user, realm): (i32, i32),
    delay_days: u8,
    template: &str,
    context: Value,
) -> Result<(), Error> {
    let data = json!({
        "template_prefix": template, "context": context, "language": "en",
        "from_name": null, "from_address": null,
    })
    .to_string();
    tx.execute(
        "WITH email AS (
            INSERT INTO zulip.zerver_scheduledemail (scheduled_timestamp, data, realm_id, type)
            VALUES (now() + make_interval(days => $1, hours => -1),$2,$3,1) RETURNING id
         ) INSERT INTO zulip.zerver_scheduledemail_users (scheduledemail_id,userprofile_id)
         SELECT email.id,$4 FROM email",
        &[&i32::from(delay_days), &data, &realm, &user],
    )
    .await?;
    Ok(())
}

pub(in crate::http) async fn unsubscribe(
    State(state): State<UserReads>,
    Path(key): Path<String>,
    headers: HeaderMap,
) -> Response {
    let valid_key = key.len() == 24 && key.bytes().all(|b| matches!(b, b'a'..=b'z' | b'2'..=b'7'));
    if !valid_key || subdomain(&headers, &state.external_host).as_deref() != Some("") {
        return page(
            StatusCode::NOT_FOUND,
            "This welcome email link is invalid or has expired.",
        );
    }
    match clear(&state, &key).await {
        Ok(true) => page(
            StatusCode::OK,
            "You have unsubscribed from Zulip welcome emails.",
        ),
        Ok(false) => page(
            StatusCode::NOT_FOUND,
            "This welcome email link is invalid or has expired.",
        ),
        Err(error) => {
            eprintln!("Could not update the welcome email subscription: {error}");
            page(
                StatusCode::SERVICE_UNAVAILABLE,
                "The welcome email subscription could not be updated.",
            )
        }
    }
}

fn page(status: StatusCode, text: &str) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, NEVER_CACHE), (header::REFERRER_POLICY, "no-referrer")],
        Html(format!("<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><title>Zulip</title><p>{text}</p></html>")),
    ).into_response()
}

async fn clear(state: &UserReads, key: &str) -> Result<bool, Error> {
    let mut db = state.database.writer().await?;
    let tx = db.transaction().await?;
    let Some(row) = tx
        .query_opt(
            "SELECT u.id, r.id FROM zulip.confirmation_confirmation c
         JOIN zulip.django_content_type t ON t.id=c.content_type_id
         JOIN zulip.zerver_userprofile u ON u.id=c.object_id AND u.realm_id=c.realm_id
         JOIN zulip.zerver_realm r ON r.id=c.realm_id
         WHERE c.type=4 AND c.confirmation_key=$1 AND r.string_id='' AND NOT r.deactivated
           AND t.app_label='zerver' AND t.model='userprofile'
           AND (c.expiry_date IS NULL OR c.expiry_date >= statement_timestamp())",
            &[&key],
        )
        .await?
    else {
        return Ok(false);
    };
    let user: i32 = row.try_get(0)?;
    let realm: i32 = row.try_get(1)?;
    clear_scheduled(&tx, user, realm, 1).await?;
    tx.commit().await?;
    Ok(true)
}

pub(super) async fn clear_scheduled(
    tx: &Transaction<'_>,
    user: i32,
    realm: i32,
    email_type: i16,
) -> Result<(), Error> {
    let ids = tx.query(
        "SELECT e.id FROM zulip.zerver_scheduledemail e
         WHERE e.realm_id=$1 AND e.type=$3 AND EXISTS (SELECT 1 FROM zulip.zerver_scheduledemail_users m
            WHERE m.scheduledemail_id=e.id AND m.userprofile_id=$2)
         ORDER BY e.id FOR UPDATE OF e",
        &[&realm, &user, &email_type],
    ).await?.iter().map(|row| row.try_get::<_, i64>(0)).collect::<Result<Vec<_>, _>>()?;
    tx.execute(
        "DELETE FROM zulip.zerver_scheduledemail_users WHERE scheduledemail_id=ANY($1) AND userprofile_id=$2",
        &[&ids, &user],
    ).await?;
    tx.execute(
        "DELETE FROM zulip.zerver_scheduledemail e WHERE e.id=ANY($1)
           AND NOT EXISTS (SELECT 1 FROM zulip.zerver_scheduledemail_users m WHERE m.scheduledemail_id=e.id)",
        &[&ids],
    ).await?;
    Ok(())
}
