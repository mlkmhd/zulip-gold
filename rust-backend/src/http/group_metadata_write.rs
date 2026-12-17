use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction, error::SqlState};

use crate::{
    group_listing::load_user_group_for_reactivation, send_permissions::RECURSIVE_GROUP_IDS_SQL,
};

use super::{database::postgres_sql, form::Form, group_permission_write, realm_write::RealmWrite};

pub(super) const PATH: &str = "/api/v1/user_groups/{id}";
pub(super) const SESSION_PATH: &str = "/json/user_groups/{id}";
pub(super) const FIELDS: &[&str] = &[
    "client",
    "name",
    "description",
    "deactivated",
    "can_add_members_group",
    "can_join_group",
    "can_leave_group",
    "can_manage_group",
    "can_mention_group",
    "can_remove_members_group",
];

pub(super) struct Change {
    id: i64,
    name: Option<String>,
    description: Option<String>,
    reactivate: bool,
    permissions: Vec<(&'static str, group_permission_write::Change)>,
}

pub(super) struct Prepared<'a> {
    pub transaction: Transaction<'a>,
    pub events: Vec<Value>,
    pub recipients: Vec<i32>,
}

pub(super) fn supported_name(name: &str) -> bool {
    !name
        .trim_matches(crate::draft_text::is_python_whitespace)
        .is_empty()
        && !name.contains('\0')
        && name.chars().count() <= 100
        && !["@", "role:", "user:", "stream:", "channel:"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
}

impl Change {
    pub fn from_form(id: i64, form: &Form) -> Option<Self> {
        if form.value("method").is_some() {
            return None;
        }
        let name = form.value("name");
        let description = form.value("description");
        let deactivated = form.json_bool("deactivated").ok()?;
        let mut permissions = Vec::new();
        for &setting in group_permission_write::SETTINGS {
            if let Some(raw) = form.value(setting) {
                permissions.push((setting, serde_json::from_str(raw).ok()?));
            }
        }
        if name.is_none()
            && description.is_none()
            && deactivated.is_none()
            && permissions.is_empty()
        {
            return None;
        }
        if name.is_some_and(|name| !supported_name(name))
            || description.is_some_and(|value| value.contains('\0'))
        {
            return None;
        }
        Some(Self {
            id,
            name: name.map(str::to_owned),
            description: description.map(str::to_owned),
            reactivate: deactivated == Some(false),
            permissions,
        })
    }

    pub async fn prepare<'a>(
        &self,
        transaction: Transaction<'a>,
        actor: i32,
        realm: i32,
    ) -> Result<Option<Prepared<'a>>, Box<dyn std::error::Error + Send + Sync>> {
        let write = RealmWrite::lock(transaction, actor, realm).await?;
        if !write.has_actor() {
            return Ok(None);
        }
        let transaction = write.transaction;
        let Some(row) = transaction.query_opt(
            "SELECT g.name, g.description, g.deactivated, g.can_manage_group_id, r.can_manage_all_groups_id
             FROM zulip.zerver_namedusergroup AS g
             JOIN zulip.zerver_usergroup AS base ON base.id = g.usergroup_ptr_id AND base.realm_id = g.realm_id
             JOIN zulip.zerver_realm AS r ON r.id = g.realm_id
             JOIN zulip.zerver_userprofile AS u ON u.realm_id = r.id
             WHERE g.usergroup_ptr_id = $1 AND g.realm_id = $2 AND u.id = $3 AND u.is_active
               AND u.role != 600 AND NOT r.deactivated AND NOT g.is_system_group
             FOR UPDATE OF g, base",
            &[&self.id, &realm, &actor],
        ).await? else {
            return Ok(None);
        };
        let group_permission: i64 = row.try_get("can_manage_group_id")?;
        let realm_permission: i64 = row.try_get("can_manage_all_groups_id")?;
        let groups = transaction
            .query(&postgres_sql(RECURSIVE_GROUP_IDS_SQL), &[&actor])
            .await?;
        let mut allowed = false;
        for group in groups {
            let id: i64 = group.try_get(0)?;
            if id == group_permission || id == realm_permission {
                allowed = true;
                break;
            }
        }
        if !allowed {
            return Ok(None);
        }
        let old_name: String = row.try_get("name")?;
        let old_description: String = row.try_get("description")?;
        let deactivated: bool = row.try_get("deactivated")?;
        let mut events = Vec::new();
        if let Some(name) = self.name.as_ref().filter(|name| *name != &old_name) {
            match transaction
                .execute(
                    "UPDATE zulip.zerver_namedusergroup SET name = $1 WHERE usergroup_ptr_id = $2",
                    &[name, &self.id],
                )
                .await
            {
                Ok(_) => {}
                Err(error) if error.code() == Some(&SqlState::UNIQUE_VIOLATION) => return Ok(None),
                Err(error) => return Err(error.into()),
            }
            self.audit(&transaction, realm, actor, 720, &old_name, name)
                .await?;
            events.push(json!({"type":"user_group", "op":"update", "group_id":self.id, "data":{"name":name}, "deactivated":deactivated}));
        }
        if let Some(description) = self
            .description
            .as_ref()
            .filter(|description| *description != &old_description)
        {
            transaction.execute(
                "UPDATE zulip.zerver_namedusergroup SET description = $1 WHERE usergroup_ptr_id = $2",
                &[description, &self.id],
            ).await?;
            self.audit(
                &transaction,
                realm,
                actor,
                721,
                &old_description,
                description,
            )
            .await?;
            events.push(json!({"type":"user_group", "op":"update", "group_id":self.id, "data":{"description":description}}));
        }
        if self.reactivate && deactivated {
            transaction.execute(
                "UPDATE zulip.zerver_namedusergroup SET deactivated = false WHERE usergroup_ptr_id = $1",
                &[&self.id],
            ).await?;
            let Some(group) =
                load_user_group_for_reactivation(&transaction, realm, self.id).await?
            else {
                return Ok(None);
            };
            transaction.execute(
                "INSERT INTO zulip.zerver_realmauditlog
                   (realm_id, acting_user_id, event_type, event_time, extra_data, backfilled, modified_user_group_id)
                 VALUES ($1, $2, 724, clock_timestamp(), '{}'::jsonb, false, $3)",
                &[&realm, &actor, &self.id],
            ).await?;
            events.push(json!({"type":"user_group", "op":"update", "group_id":self.id, "data":{"deactivated":false}}));
            events.push(
                json!({"type":"user_group", "op":"add", "group":group, "for_reactivation":true}),
            );
        }
        match group_permission_write::apply(
            &transaction,
            self.id,
            realm,
            actor,
            &self.permissions,
            &mut events,
        )
        .await
        {
            Ok(true) => {}
            Ok(false) => return Ok(None),
            Err(error) if error.code() == Some(&SqlState::LOCK_NOT_AVAILABLE) => return Ok(None),
            Err(error) => return Err(error.into()),
        }
        let recipients = if events.is_empty() {
            Vec::new()
        } else {
            transaction.query(
                "SELECT id FROM zulip.zerver_userprofile WHERE realm_id=$1 AND is_active ORDER BY id",
                &[&realm],
            ).await?.iter().map(|row| row.try_get(0)).collect::<Result<_, Error>>()?
        };
        Ok(Some(Prepared {
            transaction,
            events,
            recipients,
        }))
    }

    async fn audit(
        &self,
        tx: &Transaction<'_>,
        realm: i32,
        actor: i32,
        event_type: i16,
        old: &str,
        new: &str,
    ) -> Result<(), Error> {
        tx.execute(
            "INSERT INTO zulip.zerver_realmauditlog
               (realm_id, acting_user_id, event_type, event_time, extra_data, backfilled, modified_user_group_id)
             VALUES ($1, $2, $3, clock_timestamp(), jsonb_build_object('1', $4::text, '2', $5::text), false, $6)",
            &[&realm, &actor, &event_type, &old, &new, &self.id],
        ).await?;
        Ok(())
    }
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_group_metadata_web"
    } else {
        "@zulip_django_group_metadata_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}
