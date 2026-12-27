use std::collections::{BTreeMap, BTreeSet};

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_postgres::{Error, Row, Transaction};
use unicode_properties::{GeneralCategoryGroup, UnicodeGeneralCategory};

use super::{form::Form, visible_target};

pub(super) const PATH: &str = "/api/v1/users/me/profile_data";
pub(super) const SESSION_PATH: &str = "/json/users/me/profile_data";
const SHORT_TEXT: i16 = 1;
const PARAGRAPH: i16 = 2;
const DROPDOWN: i16 = 3;
const DATE: i16 = 4;
const URL: i16 = 5;
const USER: i16 = 6;
const EXTERNAL_ACCOUNT: i16 = 7;
const PRONOUNS: i16 = 8;

#[derive(Deserialize)]
#[serde(untagged)]
enum InputValue {
    Text(String),
    Users(Vec<i32>),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Item {
    id: i64,
    value: InputValue,
}

pub(super) enum Change {
    Patch(Vec<Item>),
    Remove(Vec<i64>),
}

enum Mutation {
    Set(String, Option<String>),
    Remove,
}

pub(super) struct Prepared<'a> {
    transaction: Transaction<'a>,
    public: bool,
    mutations: Vec<(i64, Mutation)>,
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_profile_data_web"
    } else {
        "@zulip_django_profile_data_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}

impl Change {
    pub fn activity_name(&self) -> &'static str {
        match self {
            Self::Patch(_) => "update_user_custom_profile_data",
            Self::Remove(_) => "remove_user_custom_profile_data",
        }
    }

    pub fn from_form(form: &Form, remove: bool) -> Option<Self> {
        let data = form.value("data")?;
        if remove {
            serde_json::from_str::<Vec<i64>>(data)
                .ok()
                .map(Self::Remove)
        } else {
            let items = serde_json::from_str::<Vec<Item>>(data).ok()?;
            let mut ids = BTreeSet::new();
            items
                .iter()
                .all(|item| ids.insert(item.id))
                .then_some(Self::Patch(items))
        }
    }

    pub async fn prepare<'tx>(
        &self,
        transaction: Transaction<'tx>,
        user: i32,
        realm: i32,
    ) -> Result<Option<Prepared<'tx>>, Error> {
        let Some(actor) = transaction
            .query_opt(
                "SELECT u.role, policy.name
             FROM zulip.zerver_userprofile AS u
             JOIN zulip.zerver_realm AS r ON r.id = u.realm_id
             JOIN zulip.zerver_namedusergroup AS policy
               ON policy.usergroup_ptr_id = r.can_access_all_users_group_id
              AND policy.realm_id = r.id AND policy.is_system_group
              AND policy.name IN ('role:everyone', 'role:members')
             WHERE u.id = $1 AND r.id = $2 AND u.is_active AND NOT u.is_bot AND NOT r.deactivated
             FOR NO KEY UPDATE OF u",
                &[&user, &realm],
            )
            .await?
        else {
            return Ok(None);
        };
        let admin = matches!(actor.try_get(0)?, 100_i16 | 200);
        let public = actor.try_get::<_, &str>(1)? == "role:everyone";
        let ids = match self {
            Self::Patch(items) => items.iter().map(|item| item.id).collect(),
            Self::Remove(ids) => ids.clone(),
        };
        let rows = transaction.query(
            "SELECT f.id, f.field_type, f.field_data, f.editable_by_user, v.value, v.rendered_value
             FROM zulip.zerver_customprofilefield AS f
             LEFT JOIN zulip.zerver_customprofilefieldvalue AS v
               ON v.field_id = f.id AND v.user_profile_id = $1
             WHERE f.realm_id = $2 AND f.id = ANY($3) ORDER BY f.id FOR SHARE OF f",
            &[&user, &realm, &ids],
        ).await?;
        let fields = rows
            .iter()
            .map(|row| row.try_get("id").map(|id: i64| (id, row)))
            .collect::<Result<BTreeMap<_, _>, _>>()?;
        for id in &ids {
            if !matches!(
                fields.get(id).map(|row| row.try_get::<_, bool>("editable_by_user")).transpose()?,
                Some(editable) if editable || admin
            ) {
                return Ok(None);
            }
        }
        let mut mutations = Vec::new();
        match self {
            Self::Patch(items) => {
                for item in items {
                    let Some(mutation) =
                        item.mutation(&transaction, realm, fields[&item.id]).await?
                    else {
                        return Ok(None);
                    };
                    mutations.push((item.id, mutation));
                }
            }
            Self::Remove(ids) => {
                for &id in ids {
                    let field = fields[&id];
                    if !valid_stored_value(field)? {
                        return Ok(None);
                    }
                    mutations.push((id, Mutation::Remove));
                }
            }
        }
        Ok(Some(Prepared {
            transaction,
            public,
            mutations,
        }))
    }
}

fn choices(field: &Row) -> Result<Option<BTreeMap<String, Value>>, Error> {
    Ok(serde_json::from_str(field.try_get("field_data")?).ok())
}

fn valid_stored_value(field: &Row) -> Result<bool, Error> {
    let Some(value) = field
        .try_get::<_, Option<&str>>("value")?
        .filter(|value| !value.is_empty())
    else {
        return Ok(true);
    };
    Ok(match field.try_get("field_type")? {
        DROPDOWN => choices(field)?
            .and_then(|options| options.get(value)?.get("text")?.as_str().map(str::to_owned))
            .is_some(),
        USER => serde_json::from_str::<Vec<i32>>(value).is_ok(),
        _ => true,
    })
}

impl Item {
    async fn mutation(
        &self,
        transaction: &Transaction<'_>,
        realm: i32,
        field: &Row,
    ) -> Result<Option<Mutation>, Error> {
        if !valid_stored_value(field)? {
            return Ok(None);
        }
        let kind: i16 = field.try_get("field_type")?;
        if !matches!(kind, SHORT_TEXT | PARAGRAPH)
            && field
                .try_get::<_, Option<&str>>("rendered_value")?
                .is_some()
        {
            return Ok(None);
        }
        let (value, rendered) = match &self.value {
            InputValue::Text(value) => {
                let Some(rendered) = text_value(value, kind, field)? else {
                    return Ok(None);
                };
                (value.clone(), rendered)
            }
            InputValue::Users(users) if kind == USER => {
                let valid: bool = transaction
                    .query_one(
                        "SELECT NOT EXISTS (
                       SELECT 1 FROM unnest($2::integer[]) AS requested(id)
                       LEFT JOIN zulip.zerver_userprofile AS u
                         ON u.id = requested.id AND u.realm_id = $1 AND u.is_active AND NOT u.is_bot
                       WHERE u.id IS NULL
                     )",
                        &[&realm, users],
                    )
                    .await?
                    .try_get(0)?;
                if !valid {
                    return Ok(None);
                }
                (
                    serde_json::to_string(users).expect("profile user IDs serialize"),
                    None,
                )
            }
            _ => return Ok(None),
        };
        Ok(Some(Mutation::Set(value, rendered)))
    }
}

pub(super) fn render_sync_text(value: &str, field: &Row) -> Result<Option<Option<String>>, Error> {
    text_value(value, field.try_get("field_type")?, field)
}

pub(super) fn sync_text_display(value: &str, field: &Row) -> Result<Option<String>, Error> {
    if value.is_empty() || field.try_get::<_, i16>("field_type")? != DROPDOWN {
        return Ok(Some(value.to_owned()));
    }
    Ok(choices(field)?
        .and_then(|options| options.get(value)?.get("text")?.as_str().map(str::to_owned)))
}

fn text_value(value: &str, kind: i16, field: &Row) -> Result<Option<Option<String>>, Error> {
    if value.contains('\0') {
        return Ok(None);
    }
    let rendered = match kind {
        SHORT_TEXT | PARAGRAPH => {
            let limit = if kind == SHORT_TEXT { 50 } else { 500 };
            if value.chars().count() > limit
                || value.trim() != value
                || !value.chars().all(|c| {
                    c.is_alphanumeric()
                        || matches!(c, ' ' | '\u{200c}' | '\u{200d}')
                        || c.general_category_group() == GeneralCategoryGroup::Mark
                })
            {
                return Ok(None);
            }
            Some(if value.is_empty() {
                String::new()
            } else {
                format!("<p>{value}</p>")
            })
        }
        EXTERNAL_ACCOUNT | PRONOUNS if value.chars().count() <= 50 => None,
        DROPDOWN
            if choices(field)?.is_some_and(|options| {
                options
                    .get(value)
                    .and_then(|choice| choice.get("text"))
                    .is_some_and(Value::is_string)
            }) =>
        {
            None
        }
        DATE if crate::markdown_timestamp::iso_calendar_date(value) => None,
        URL if simple_url(value) => None,
        _ => return Ok(None),
    };
    Ok(Some(rendered))
}

fn simple_url(value: &str) -> bool {
    let Some(rest) = value
        .strip_prefix("https://")
        .or_else(|| value.strip_prefix("http://"))
    else {
        return false;
    };
    let hostname = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let Some((_, suffix)) = hostname.rsplit_once('.') else {
        return false;
    };
    hostname.len() <= 253
        && (2..=63).contains(&suffix.len())
        && suffix.bytes().all(|b| b.is_ascii_alphabetic())
        && hostname.split('.').all(|label| {
            !label.starts_with('-')
                && !label.ends_with('-')
                && (1..=63).contains(&label.len())
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        && value.len() <= 2048
        && rest.bytes().all(|b| b.is_ascii_graphic() && b != b'\\')
}

impl Prepared<'_> {
    pub async fn apply(self, user: i32, realm: i32) -> Result<(Vec<i32>, Vec<Value>), Error> {
        let mut events = Vec::new();
        for (id, mutation) in self.mutations {
            let event = match mutation {
                Mutation::Set(value, rendered) => {
                    let changes = self
                        .transaction
                        .execute(
                            "INSERT INTO zulip.zerver_customprofilefieldvalue AS existing
                           (user_profile_id, field_id, value, rendered_value)
                         VALUES ($1, $2, $3, $4)
                         ON CONFLICT (user_profile_id, field_id) DO UPDATE
                         SET value = EXCLUDED.value, rendered_value = EXCLUDED.rendered_value
                         WHERE existing.value IS DISTINCT FROM EXCLUDED.value",
                            &[&user, &id, &value, &rendered],
                        )
                        .await?;
                    if changes == 0 {
                        continue;
                    }
                    let mut data = json!({"id": id, "value": value});
                    if let Some(rendered) = rendered.filter(|text| !text.is_empty()) {
                        data["rendered_value"] = json!(rendered);
                    }
                    data
                }
                Mutation::Remove => {
                    if self
                        .transaction
                        .execute(
                            "DELETE FROM zulip.zerver_customprofilefieldvalue
                         WHERE user_profile_id = $1 AND field_id = $2",
                            &[&user, &id],
                        )
                        .await?
                        == 0
                    {
                        continue;
                    }
                    json!({"id": id, "value": null})
                }
            };
            events.push(json!({
                "type": "realm_user",
                "op": "update",
                "person": {"user_id": user, "custom_profile_field": event},
            }));
        }
        let recipients = if events.is_empty() {
            Vec::new()
        } else {
            visible_target::event_viewers(&self.transaction, realm, user, self.public).await?
        };
        self.transaction.commit().await?;
        Ok((recipients, events))
    }
}
