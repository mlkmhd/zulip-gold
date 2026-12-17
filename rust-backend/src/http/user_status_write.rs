use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction};

use super::{
    ScheduledEmoji,
    emoji_request::{EmojiRequest, InvalidEmoji},
    form::Form,
};
use crate::{
    draft_text::is_python_whitespace,
    user_status::{StatusUpdateError, prepare_status_update},
};

pub(super) const PATH: &str = "/api/v1/users/me/status";
pub(super) const SESSION_PATH: &str = "/json/users/me/status";

const MAX_STATUS_LENGTH: usize = 60;

#[derive(Clone, Copy)]
pub(super) enum Target {
    Own,
    Admin(i32),
}

pub(super) struct StatusWrite {
    pub target: Target,
    text: Option<String>,
    emoji_name: Option<String>,
    emoji_data: Result<(Option<String>, Option<String>), StatusUpdateError>,
}

pub(super) enum Rejection {
    MissingUser,
    InactiveUser,
    Restricted,
    Bot,
    Invalid(StatusUpdateError),
    InvalidEmoji(InvalidEmoji),
}

pub(super) enum Outcome {
    Rejected(Rejection),
    Updated { event: Value, recipients: Vec<i32> },
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_user_status_web"
    } else {
        "@zulip_django_user_status_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}

impl StatusWrite {
    pub fn from_form(form: &Form, target: Target, has_emoji_catalog: bool) -> Option<Self> {
        // Away changes the realm presence settings and invalidates the user
        // cache. Emoji selection needs the installation's emoji catalog.
        if form.post_value("method").is_some()
            || (matches!(target, Target::Own) && form.value("away").is_some())
        {
            return None;
        }
        let text = form.value("status_text").map(str::trim);
        if text.is_some_and(|text| text.chars().count() > MAX_STATUS_LENGTH || text.contains('\0'))
        {
            return None;
        }
        let text = text.map(|text| text.trim_matches(is_python_whitespace));
        let name = form.value("emoji_name");
        if name.is_some_and(|name| {
            !name.is_empty()
                && (!has_emoji_catalog
                    || [
                        Some(name),
                        form.value("emoji_code"),
                        form.value("reaction_type"),
                    ]
                    .into_iter()
                    .flatten()
                    .any(|value| value.contains('\0')))
        }) {
            return None;
        }
        let emoji_data = prepare_status_update(
            None,
            text,
            name,
            form.value("emoji_code"),
            form.value("reaction_type"),
        )
        .map(|(code, kind)| (code.map(str::to_owned), kind.map(str::to_owned)));
        Some(Self {
            target,
            text: text.map(str::to_owned),
            emoji_name: name.map(str::to_owned),
            emoji_data,
        })
    }

    pub async fn apply(
        &self,
        transaction: &Transaction<'_>,
        actor: i32,
        realm: i32,
        client: i32,
        catalog: Option<&ScheduledEmoji>,
    ) -> Result<Outcome, Error> {
        let user = match self.target {
            Target::Own => actor,
            Target::Admin(id) => id,
        };
        let Some(row) = transaction
            .query_opt(
                "SELECT actor.role, actor.bot_type, target.is_bot, target.is_active,
                target.bot_owner_id,
                EXISTS (
                    SELECT 1 FROM zulip.zerver_namedusergroup AS policy
                    WHERE policy.usergroup_ptr_id = r.can_access_all_users_group_id
                      AND policy.realm_id = r.id AND policy.is_system_group
                      AND policy.name = 'role:everyone'
                ) AS public_profiles
             FROM zulip.zerver_userprofile AS actor
             JOIN zulip.zerver_realm AS r ON r.id = actor.realm_id
             JOIN zulip.zerver_userprofile AS target ON target.realm_id = r.id
             WHERE actor.id = $1 AND r.id = $2 AND target.id = $3 AND actor.is_active
             FOR NO KEY UPDATE OF target",
                &[&actor, &realm, &user],
            )
            .await?
        else {
            return Ok(Outcome::Rejected(Rejection::MissingUser));
        };
        let rejected = match self.target {
            Target::Own if row.try_get::<_, Option<i16>>("bot_type")?.is_some() => {
                Some(Rejection::Bot)
            }
            Target::Admin(_) if row.try_get("is_bot")? => Some(Rejection::MissingUser),
            Target::Admin(_) if !row.try_get::<_, bool>("is_active")? => {
                Some(Rejection::InactiveUser)
            }
            Target::Admin(_)
                if !matches!(row.try_get::<_, i16>("role")?, 100 | 200)
                    && row.try_get::<_, Option<i32>>("bot_owner_id")? != Some(actor) =>
            {
                Some(Rejection::Restricted)
            }
            _ => None,
        };
        if let Some(rejection) = rejected {
            return Ok(Outcome::Rejected(rejection));
        }
        let (code, reaction_type) = match &self.emoji_data {
            Ok(data) => data,
            Err(error) => return Ok(Outcome::Rejected(Rejection::Invalid(*error))),
        };
        let emoji_name = self.emoji_name.as_deref();
        let resolved;
        let (code, reaction_type) = match emoji_name {
            None => (None, None),
            Some("") => (code.as_deref(), reaction_type.as_deref()),
            Some(name) => {
                let request = EmojiRequest {
                    name,
                    code: code.as_deref(),
                    reaction_type: reaction_type.as_deref(),
                };
                let (code, kind) = match request
                    .resolve(
                        transaction,
                        realm,
                        catalog.expect("emoji catalog configured"),
                    )
                    .await?
                {
                    Ok(data) => data,
                    Err(error) => return Ok(Outcome::Rejected(Rejection::InvalidEmoji(error))),
                };
                resolved = code;
                (Some(resolved.as_str()), Some(kind))
            }
        };

        transaction.execute(
            "INSERT INTO zulip.zerver_userstatus AS status
                (user_profile_id, client_id, timestamp, status_text, emoji_name, emoji_code, reaction_type)
             VALUES ($1, $2, clock_timestamp(), COALESCE($3, ''), COALESCE($4, ''),
                     COALESCE($5, ''), COALESCE($6, 'unicode_emoji'))
             ON CONFLICT (user_profile_id) DO UPDATE SET
                client_id = EXCLUDED.client_id, timestamp = EXCLUDED.timestamp,
                status_text = COALESCE($3, status.status_text),
                emoji_name = COALESCE($4, status.emoji_name),
                emoji_code = COALESCE($5, status.emoji_code),
                reaction_type = COALESCE($6, status.reaction_type)",
            &[&user, &client, &self.text, &emoji_name, &code, &reaction_type],
        ).await?;
        let public: bool = row.try_get::<_, bool>("public_profiles")? || row.try_get("is_bot")?;
        let recipients = transaction
            .query(
                "SELECT id FROM zulip.zerver_userprofile
             WHERE realm_id = $1 AND is_active AND ($3 OR role <> 600 OR id = $2)
             UNION
             SELECT audience.user_profile_id
             FROM zulip.zerver_subscription AS own
             JOIN zulip.zerver_recipient AS recipient ON recipient.id = own.recipient_id
             JOIN zulip.zerver_subscription AS audience ON audience.recipient_id = own.recipient_id
             WHERE NOT $3 AND own.user_profile_id = $2 AND own.active
               AND recipient.type IN (2, 3) AND audience.active AND audience.is_user_active
             ORDER BY 1",
                &[&realm, &user, &public],
            )
            .await?
            .iter()
            .map(|row| row.try_get(0))
            .collect::<Result<_, Error>>()?;
        let mut event = json!({"type": "user_status", "user_id": user});
        if let Some(text) = &self.text {
            event["status_text"] = json!(text);
        }
        if let Some(name) = emoji_name {
            event["emoji_name"] = json!(name);
            event["emoji_code"] = json!(code);
            event["reaction_type"] = json!(reaction_type);
        }
        Ok(Outcome::Updated { event, recipients })
    }
}
