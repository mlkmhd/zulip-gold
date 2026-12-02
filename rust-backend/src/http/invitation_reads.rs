//! Realm-scoped invitation list projection for the authenticated read pilot.

use std::io;

use serde::{Deserialize, Serialize};
use tokio_postgres::Client;

pub(super) const PATH: &str = "/api/v1/invites";
pub(super) const SESSION_PATH: &str = "/json/invites";

const SQL: &str = "
    WITH actor AS (
        SELECT u.id, u.realm_id, u.role, u.bot_type, realm.string_id
        FROM zulip.zerver_userprofile u
        JOIN zulip.zerver_realm realm ON realm.id = u.realm_id
        WHERE u.id = $1 AND u.realm_id = $2 AND u.is_active
    )
    SELECT actor.role, actor.bot_type, actor.string_id, invite.*
    FROM actor
    LEFT JOIN LATERAL (
        SELECT 1 AS kind, p.id, p.referred_by_id, p.invited_as,
               p.email, p.notify_referrer_on_join,
               NULL::varchar AS confirmation_key,
               trunc(extract(epoch FROM p.invited_at))::bigint AS invited,
               trunc(extract(epoch FROM c.expiry_date))::bigint AS expiry_date
        FROM zulip.zerver_preregistrationuser AS p
        JOIN zulip.confirmation_confirmation AS c ON c.object_id = p.id
        JOIN zulip.django_content_type AS t
            ON t.id = c.content_type_id AND t.app_label = 'zerver'
            AND t.model = 'preregistrationuser'
        WHERE actor.role <> 600 AND actor.bot_type IS NULL
          AND p.realm_id = actor.realm_id AND p.status NOT IN (1, 2)
          AND p.referred_by_id IS NOT NULL
          AND (actor.role IN (100, 200) OR p.referred_by_id = actor.id)
          AND c.realm_id = actor.realm_id AND c.type = 2
          AND (c.expiry_date IS NULL OR c.expiry_date >= statement_timestamp())
        UNION ALL
        SELECT 2 AS kind, p.id, p.referred_by_id, p.invited_as,
               NULL::varchar AS email, NULL::boolean AS notify_referrer_on_join,
               c.confirmation_key,
               trunc(extract(epoch FROM c.date_sent))::bigint AS invited,
               trunc(extract(epoch FROM c.expiry_date))::bigint AS expiry_date
        FROM zulip.zerver_multiuseinvite AS p
        JOIN zulip.confirmation_confirmation AS c ON c.object_id = p.id
        JOIN zulip.django_content_type AS t
            ON t.id = c.content_type_id AND t.app_label = 'zerver'
            AND t.model = 'multiuseinvite'
        WHERE actor.role <> 600 AND actor.bot_type IS NULL
          AND p.realm_id = actor.realm_id AND p.status <> 2
          AND (actor.role IN (100, 200) OR p.referred_by_id = actor.id)
          AND c.realm_id = actor.realm_id AND c.type = 6
          AND (c.expiry_date IS NULL OR c.expiry_date >= statement_timestamp())
    ) AS invite ON TRUE
    ORDER BY invite.kind, invite.id
";

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum Invitation {
    Email {
        email: String,
        invited_by_user_id: i32,
        invited: i64,
        expiry_date: Option<i64>,
        id: i64,
        invited_as: i16,
        is_multiuse: bool,
        notify_referrer_on_join: bool,
    },
    Reusable {
        invited_by_user_id: i32,
        invited: i64,
        expiry_date: Option<i64>,
        id: i64,
        link_url: String,
        invited_as: i16,
        is_multiuse: bool,
    },
}

#[derive(PartialEq, Eq)]
pub enum InvitationRead {
    MissingActor,
    Guest,
    Bot,
    Allowed(Vec<Invitation>),
}

/// Fetch only rows the authenticated viewer can manage. The origin is a
/// trusted canonical URL selected for the viewer's realm, not a request value.
pub async fn read(
    db: &Client,
    viewer_id: i32,
    realm_id: i32,
    realm_url: &str,
) -> io::Result<InvitationRead> {
    read_with_origin(db, viewer_id, realm_id, |_| realm_url.to_owned()).await
}

pub(super) async fn read_with_origin(
    db: &Client,
    viewer_id: i32,
    realm_id: i32,
    origin: impl FnOnce(&str) -> String,
) -> io::Result<InvitationRead> {
    let rows = db
        .query(SQL, &[&viewer_id, &realm_id])
        .await
        .map_err(io::Error::other)?;
    let Some(first) = rows.first() else {
        return Ok(InvitationRead::MissingActor);
    };
    let role: i16 = first.try_get("role").map_err(io::Error::other)?;
    if role == 600 {
        return Ok(InvitationRead::Guest);
    }
    let bot: Option<i16> = first.try_get("bot_type").map_err(io::Error::other)?;
    if bot.is_some() {
        return Ok(InvitationRead::Bot);
    }
    let realm_url = origin(first.try_get("string_id").map_err(io::Error::other)?);
    let mut invitations = Vec::new();
    for row in rows {
        let kind: Option<i32> = row.try_get("kind").map_err(io::Error::other)?;
        let Some(kind) = kind else { continue };
        let invited_by_user_id = row.try_get("referred_by_id").map_err(io::Error::other)?;
        let invited = row.try_get("invited").map_err(io::Error::other)?;
        let expiry_date = row.try_get("expiry_date").map_err(io::Error::other)?;
        let id = row.try_get("id").map_err(io::Error::other)?;
        let invited_as = row.try_get("invited_as").map_err(io::Error::other)?;
        if kind == 1 {
            invitations.push(Invitation::Email {
                email: row.try_get("email").map_err(io::Error::other)?,
                invited_by_user_id,
                invited,
                expiry_date,
                id,
                invited_as,
                is_multiuse: false,
                notify_referrer_on_join: row
                    .try_get("notify_referrer_on_join")
                    .map_err(io::Error::other)?,
            });
        } else {
            let key: &str = row.try_get("confirmation_key").map_err(io::Error::other)?;
            if key.is_empty()
                || !key
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid stored invitation",
                ));
            }
            invitations.push(Invitation::Reusable {
                invited_by_user_id,
                invited,
                expiry_date,
                id,
                link_url: format!("{realm_url}/join/{key}/"),
                invited_as,
                is_multiuse: true,
            });
        }
    }
    Ok(InvitationRead::Allowed(invitations))
}
