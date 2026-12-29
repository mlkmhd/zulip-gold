use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction};

use super::{
    Policy, ProfileMessages,
    user_notice::{ProfileNotice, localized_changes},
};
use crate::http::profile_data_write;

pub(in crate::http) struct Replacement {
    field_name: String,
    old_value: Option<String>,
    value: String,
    old_display: String,
    display: String,
    rendered: Option<String>,
    field_id: i64,
}

impl Replacement {
    pub(super) async fn prepare(
        tx: &Transaction<'_>,
        policy: &Policy,
        user: Option<i32>,
        attribute: &str,
        value: &str,
    ) -> Result<Option<Self>, Error> {
        let Some((key, _)) = policy
            .custom_profile_fields
            .iter()
            .find(|(_, name)| *name == attribute)
        else {
            return Ok(None);
        };
        Self::prepare_mapped(tx, policy.realm_id, user, key, value).await
    }

    pub(in crate::http) async fn prepare_mapped(
        tx: &Transaction<'_>,
        realm: i32,
        user: Option<i32>,
        key: &str,
        value: &str,
    ) -> Result<Option<Self>, Error> {
        let mut matching = None;
        for field in tx
            .query(
                "SELECT id, name, field_type, field_data FROM zulip.zerver_customprofilefield
                 WHERE realm_id = $1 ORDER BY id FOR SHARE",
                &[&realm],
            )
            .await?
        {
            let name: &str = field.try_get("name")?;
            if name.to_lowercase().replace(' ', "_") == key && matching.replace(field).is_some() {
                return Ok(None);
            }
        }
        let Some(field) = matching else {
            return Ok(None);
        };
        let Some(rendered) = profile_data_write::render_sync_text(value, &field)? else {
            return Ok(None);
        };
        let field_id: i64 = field.try_get("id")?;
        let previous = if let Some(user) = user {
            tx.query_opt(
                "SELECT value, rendered_value FROM zulip.zerver_customprofilefieldvalue
                 WHERE user_profile_id = $1 AND field_id = $2 FOR UPDATE",
                &[&user, &field_id],
            )
            .await?
        } else {
            None
        };
        let old_value = previous
            .as_ref()
            .map(|row| row.try_get::<_, String>("value"))
            .transpose()?;
        if rendered.is_none()
            && previous
                .as_ref()
                .map(|row| row.try_get::<_, Option<&str>>("rendered_value"))
                .transpose()?
                .flatten()
                .is_some()
        {
            return Ok(None);
        }
        let Some(display) = profile_data_write::sync_text_display(value, &field)? else {
            return Ok(None);
        };
        let Some(old_display) = profile_data_write::sync_text_display(
            old_value.as_deref().unwrap_or_default(),
            &field,
        )?
        else {
            return Ok(None);
        };
        Ok(Some(Self {
            field_name: field.try_get("name")?,
            old_value,
            value: value.to_owned(),
            old_display,
            display,
            rendered,
            field_id,
        }))
    }

    pub(in crate::http) fn changed(&self) -> bool {
        self.old_value.as_deref() != Some(self.value.as_str())
    }

    pub(in crate::http) async fn store(
        self,
        tx: &Transaction<'_>,
        user: i32,
    ) -> Result<Option<Value>, Error> {
        let sql = if self.old_value.is_some() {
            "UPDATE zulip.zerver_customprofilefieldvalue
             SET value = $3, rendered_value = $4
             WHERE user_profile_id = $1 AND field_id = $2"
        } else {
            "INSERT INTO zulip.zerver_customprofilefieldvalue
                (user_profile_id, field_id, value, rendered_value)
             VALUES ($1, $2, $3, $4)
             ON CONFLICT (user_profile_id, field_id) DO NOTHING"
        };
        if tx
            .execute(sql, &[&user, &self.field_id, &self.value, &self.rendered])
            .await?
            == 0
        {
            return Ok(None);
        }
        let mut data = json!({"id": self.field_id, "value": self.value});
        if let Some(rendered) = self.rendered.filter(|text| !text.is_empty()) {
            data["rendered_value"] = json!(rendered);
        }
        Ok(Some(json!({
            "type": "realm_user",
            "op": "update",
            "person": {"user_id": user, "custom_profile_field": data},
        })))
    }
}

pub(in crate::http) fn display_changes(
    updates: &[Replacement],
) -> impl Iterator<Item = (&str, &str, &str)> {
    updates.iter().map(|update| {
        (
            update.field_name.as_str(),
            update.old_display.as_str(),
            update.display.as_str(),
        )
    })
}

pub(super) async fn notice(
    tx: &Transaction<'_>,
    policy: &Policy,
    messages: &ProfileMessages,
    profile_language: &str,
    user: i32,
    updates: &[Replacement],
) -> Result<Option<ProfileNotice>, Error> {
    let Some(content) = localized_changes(
        &messages.locales,
        profile_language,
        display_changes(updates),
    ) else {
        return Ok(None);
    };
    ProfileNotice::prepare(
        tx,
        policy,
        &messages.settings,
        policy.custom_profile_notification_bot.as_deref(),
        user,
        content,
    )
    .await
}
