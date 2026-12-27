//! Initial data for the browser's account and organization controls.

use serde_json::{Value, json};
use tokio_postgres::Client;

use super::super::{onboarding_write, realm_emoji};
use super::ApiError;

pub(super) fn supports(kind: &str) -> bool {
    matches!(
        kind,
        "onboarding_steps"
            | "realm_billing"
            | "realm_bot"
            | "realm_emoji"
            | "realm_embedded_bots"
            | "realm_incoming_webhook_bots"
            | "giphy"
            | "tenor"
            | "klipy"
    )
}

const OWNED_BOTS: &str = "
    WITH actor AS (
        SELECT id, role FROM zulip.zerver_userprofile WHERE id = $1 AND realm_id = $2 AND is_active
    ), bots AS (
        SELECT bot.* FROM actor JOIN zulip.zerver_userprofile bot ON bot.realm_id = $2
        WHERE bot.is_bot AND (actor.role IN (100, 200) OR bot.bot_owner_id = actor.id)
    )
    SELECT jsonb_build_object(
        'user_id', bot.id, 'default_all_public_streams', bot.default_all_public_streams,
        'default_sending_stream', sending.name, 'default_events_register_stream', registering.name,
        'services', CASE WHEN bot.bot_type = 3 THEN COALESCE((
            SELECT jsonb_agg(jsonb_build_object('base_url', service.base_url,
                'interface', service.interface, 'token', service.token) ORDER BY service.id)
            FROM zulip.zerver_service service WHERE service.user_profile_id = bot.id
        ), '[]') WHEN bot.bot_type = 4 THEN COALESCE((
            SELECT jsonb_agg(jsonb_build_object('service_name', service.name, 'config_data', conf.facts))
            FROM (SELECT name FROM zulip.zerver_service WHERE user_profile_id = bot.id ORDER BY id LIMIT 1) service
            CROSS JOIN LATERAL (
                SELECT jsonb_object_agg(key, value) AS facts FROM zulip.zerver_botconfigdata
                WHERE bot_profile_id = bot.id HAVING count(*) > 0
            ) conf
        ), '[]') ELSE '[]'::jsonb END
    )::text
    FROM bots bot
    LEFT JOIN zulip.zerver_stream sending ON sending.id = bot.default_sending_stream_id
    LEFT JOIN zulip.zerver_stream registering ON registering.id = bot.default_events_register_stream_id
    ORDER BY bot.id";

pub(super) async fn add(
    state: &mut Value,
    database: &Client,
    owner: (i32, i32),
    types: &[String],
    onboarding: Option<&onboarding_write::Policy>,
    emoji_url_base: &str,
) -> Result<(), ApiError> {
    let (user, realm) = owner;
    for kind in types {
        match kind.as_str() {
            "realm_emoji" => {
                state["realm_emoji"] =
                    json!(realm_emoji::list(database, realm, emoji_url_base).await?)
            }
            "realm_bot" => {
                let bots: Vec<Value> = database
                    .query(OWNED_BOTS, &[&user, &realm])
                    .await?
                    .iter()
                    .map(|row| {
                        serde_json::from_str(row.try_get(0)?)
                            .map_err(ApiError::database_unavailable)
                    })
                    .collect::<Result<_, ApiError>>()?;
                state["realm_bots"] = json!(bots);
            }
            "onboarding_steps" => {
                let (steps, video) = match onboarding {
                    Some(policy) => (
                        policy.unseen(database, user).await?,
                        policy.navigation_tour_video_url(),
                    ),
                    None => (json!([]), None),
                };
                state["onboarding_steps"] = steps;
                state["navigation_tour_video_url"] = json!(video);
            }
            "realm_billing" => {
                state["realm_billing"] = json!({"has_pending_sponsorship_request": false})
            }
            "realm_embedded_bots" | "realm_incoming_webhook_bots" => state[kind] = json!([]),
            "giphy" | "tenor" | "klipy" => state[format!("{kind}_api_key")] = "".into(),
            _ => {}
        }
    }
    Ok(())
}
