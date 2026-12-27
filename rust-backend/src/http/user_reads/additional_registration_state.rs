//! Account and server settings sent in authenticated registration snapshots.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use tokio_postgres::Client;

use super::super::{custom_profile_fields, default_channels_write, locale::Locales};
use super::ApiError;

pub(super) fn supports(kind: &str) -> bool {
    matches!(
        kind,
        "custom_profile_fields" | "stop_words" | "default_stream_groups" | "device" | "video_calls"
    )
}

const FIELD_TYPES: &[(&str, i16, &str)] = &[
    ("SHORT_TEXT", 1, "Short text"),
    ("PARAGRAPH", 2, "Paragraph"),
    ("DROPDOWN", 3, "Dropdown"),
    ("DATE", 4, "Date"),
    ("URL", 5, "Link"),
    ("USER", 6, "Users"),
    ("EXTERNAL_ACCOUNT", 7, "External account"),
    ("PRONOUNS", 8, "Pronouns"),
];

pub(super) fn downgrade_pronouns(fields: &mut Value) {
    if let Some(fields) = fields.as_array_mut() {
        for field in fields {
            if field["type"] == 8 {
                field["type"] = 1.into();
            }
        }
    }
}

pub(super) async fn add(
    state: &mut Value,
    database: &Client,
    owner: (i32, i32),
    types: &[String],
    locales: &Locales,
    pronouns: bool,
) -> Result<(), ApiError> {
    let (user, realm) = owner;
    for kind in types {
        match kind.as_str() {
            "custom_profile_fields" => {
                let actor = database.query_one(
                    "SELECT default_language FROM zulip.zerver_userprofile WHERE id = $1 AND realm_id = $2",
                    &[&user, &realm],
                ).await?;
                let language: &str = actor.try_get(0)?;
                let mut fields = json!(custom_profile_fields::list(database, realm).await?);
                if !pronouns {
                    downgrade_pronouns(&mut fields);
                }
                state["custom_profile_fields"] = fields;
                state["custom_profile_field_types"] = Value::Object(
                    FIELD_TYPES
                        .iter()
                        .filter(|&&(_, id, _)| id != 8 || pronouns)
                        .map(|&(key, id, label)| {
                            (
                                key.to_owned(),
                                json!({
                                    "id": id, "name": locales.gettext(language, label),
                                }),
                            )
                        })
                        .collect(),
                );
            }
            "stop_words" => {
                const STOP_WORDS: &str =
                    include_str!("../../../../puppet/zulip/files/postgresql/zulip_english.stop");
                state["stop_words"] = json!(STOP_WORDS.lines().collect::<Vec<_>>());
            }
            "default_stream_groups" => {
                let guest: bool = database.query_one(
                    "SELECT role = 600 FROM zulip.zerver_userprofile WHERE id = $1 AND realm_id = $2",
                    &[&user, &realm],
                ).await?.try_get(0)?;
                state["realm_default_stream_groups"] = if guest {
                    json!([])
                } else {
                    default_channels_write::list_groups(database, realm).await?
                };
            }
            "device" => {
                let mut devices = serde_json::Map::new();
                for row in database
                    .query(
                        "SELECT id, push_key_id, push_token_id, pending_push_token_id,
                            extract(epoch FROM push_token_last_updated_timestamp)::double precision,
                            push_registration_error_code
                     FROM zulip.zerver_device WHERE user_id = $1 ORDER BY id",
                        &[&user],
                    )
                    .await?
                {
                    let id: i64 = row.try_get(0)?;
                    let token = |value: Option<i64>| {
                        value.map(|value| STANDARD.encode(value.to_be_bytes()))
                    };
                    devices.insert(
                        id.to_string(),
                        json!({
                            "push_key_id": row.try_get::<_, Option<i64>>(1)?,
                            "push_token_id": token(row.try_get(2)?),
                            "pending_push_token_id": token(row.try_get(3)?),
                            "push_token_last_updated_timestamp": row.try_get::<_, Option<f64>>(4)?,
                            "push_registration_error_code": row.try_get::<_, Option<&str>>(5)?,
                        }),
                    );
                }
                state["devices"] = Value::Object(devices);
            }
            "video_calls" => {
                let tokens = database
                    .query_one(
                        "SELECT third_party_api_state ->> 'google_meet' IS NOT NULL,
                            third_party_api_state ->> 'webex' IS NOT NULL,
                            third_party_api_state ->> 'zoom' IS NOT NULL
                     FROM zulip.zerver_userprofile WHERE id = $1 AND realm_id = $2",
                        &[&user, &realm],
                    )
                    .await?;
                state["has_google_meet_token"] = tokens.try_get::<_, bool>(0)?.into();
                state["has_webex_token"] = tokens.try_get::<_, bool>(1)?.into();
                state["has_zoom_token"] = tokens.try_get::<_, bool>(2)?.into();
            }
            _ => {}
        }
    }
    Ok(())
}
