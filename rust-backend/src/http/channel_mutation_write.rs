use axum::{
    body::Bytes,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction, error::SqlState};

use crate::send_permissions::RECURSIVE_GROUP_IDS_SQL;

use super::{
    channel_create_write::render_description, database::postgres_sql, form::Form, local_images,
    realm_write::RealmWrite, user_reads::ignored_parameters,
};

pub(super) const FIELDS: &[&str] = &[
    "client",
    "default_push_notifications",
    "description",
    "folder_id",
    "topics_policy",
];
const UNSUPPORTED: &[&str] = &[
    "method",
    "can_add_subscribers_group",
    "can_administer_channel_group",
    "can_create_topic_group",
    "can_delete_any_message_group",
    "can_delete_own_message_group",
    "can_move_messages_out_of_channel_group",
    "can_move_messages_within_channel_group",
    "can_remove_subscribers_group",
    "can_resolve_topics_group",
    "can_send_message_group",
    "can_subscribe_group",
    "history_public_to_subscribers",
    "is_archived",
    "is_default_stream",
    "is_private",
    "is_web_public",
    "message_retention_days",
    "new_name",
];

pub(super) enum Change {
    Archive { id: i64 },
    DeleteIcon { id: i64 },
    UploadIcon { id: i64, data: Bytes },
    Update { id: i64, property: Property },
}

pub(super) enum Property {
    Folder(Option<i64>),
    DefaultPush(bool),
    TopicPolicy(i16, &'static str),
    Description(String, String),
}

pub(super) struct Prepared<'a> {
    pub transaction: Transaction<'a>,
    pub events: Vec<Value>,
    pub icon: Option<IconUpload>,
    pub recipients: Vec<i32>,
}

pub(super) struct IconUpload {
    pub path: String,
    pub url: String,
    pub png: Vec<u8>,
}

impl Change {
    pub fn from_form(id: i64, form: &Form, deleting: bool, icon: bool) -> Option<Self> {
        if form.value("method").is_some() {
            return None;
        }
        if deleting {
            return Some(if icon {
                Self::DeleteIcon { id }
            } else {
                Self::Archive { id }
            });
        }
        if UNSUPPORTED.iter().any(|field| form.value(field).is_some()) {
            return None;
        }
        let property = match (
            form.value("folder_id"),
            form.value("default_push_notifications"),
            form.value("topics_policy"),
            form.value("description"),
        ) {
            (Some(raw), None, None, None) => Property::Folder(serde_json::from_str(raw).ok()?),
            (None, Some(_), None, None) => {
                Property::DefaultPush(form.json_bool("default_push_notifications").ok()??)
            }
            (None, None, Some(raw), None) => match raw {
                "inherit" => Property::TopicPolicy(1, "inherit"),
                "allow_empty_topic" => Property::TopicPolicy(2, "allow_empty_topic"),
                "disable_empty_topic" => Property::TopicPolicy(3, "disable_empty_topic"),
                "empty_topic_only" => Property::TopicPolicy(4, "empty_topic_only"),
                _ => return None,
            },
            (None, None, None, Some(description)) => {
                let (content, rendered) = render_description(description)?;
                Property::Description(content, rendered)
            }
            _ => return None,
        };
        Some(Self::Update { id, property })
    }

    pub fn activity_name(&self) -> &'static str {
        match self {
            Self::Archive { .. } => "deactivate_stream_backend",
            Self::DeleteIcon { .. } => "delete_channel_icon",
            Self::UploadIcon { .. } => "upload_channel_icon",
            Self::Update { .. } => "update_stream_backend",
        }
    }

    pub fn ignored_parameters(&self, form: &Form) -> String {
        match self {
            Self::Archive { .. } => String::new(),
            Self::DeleteIcon { .. } | Self::UploadIcon { .. } => {
                ignored_parameters(form, &["client"])
            }
            Self::Update { .. } => ignored_parameters(form, FIELDS),
        }
    }

    pub async fn prepare<'tx>(
        &self,
        transaction: Transaction<'tx>,
        actor: i32,
        realm: i32,
    ) -> Result<Option<Prepared<'tx>>, Error> {
        let write = RealmWrite::lock(transaction, actor, realm).await?;
        if !write.has_actor() {
            return Ok(None);
        }
        let tx = &write.transaction;
        let id = match self {
            Self::Archive { id }
            | Self::DeleteIcon { id }
            | Self::UploadIcon { id, .. }
            | Self::Update { id, .. } => *id,
        };
        let row = match tx.query_opt(
            "SELECT c.name, c.recipient_id, c.is_web_public, c.invite_only, c.deactivated, c.history_public_to_subscribers,
                    c.description, c.folder_id, c.default_push_notifications, c.topics_policy,
                    c.can_administer_channel_group_id, r.can_set_topics_policy_group_id, r.send_channel_events_messages,
                    c.can_subscribe_group_id, c.can_add_subscribers_group_id, c.icon_key::text AS icon_key,
                    EXISTS(SELECT 1 FROM zulip.zerver_namedusergroup everyone
                           WHERE everyone.usergroup_ptr_id=c.can_create_topic_group_id AND everyone.is_system_group AND everyone.name='role:everyone') AS protected_topics,
                    (r.moderation_request_channel_id=$1) IS TRUE AS moderation,
                    ($1 IN (r.moderation_request_channel_id,r.new_stream_announcements_stream_id,
                            r.signup_announcements_stream_id,r.zulip_update_announcements_stream_id)) IS TRUE AS announcement,
                    EXISTS(SELECT 1 FROM zulip.zerver_defaultstream default_stream WHERE default_stream.stream_id=c.id AND default_stream.realm_id=r.id) AS is_default,
                    EXISTS(SELECT 1 FROM zulip.zerver_defaultstreamgroup_streams group_stream WHERE group_stream.stream_id=c.id) AS in_default_group
               FROM zulip.zerver_stream c JOIN zulip.zerver_realm r ON r.id=c.realm_id
               JOIN zulip.zerver_userprofile u ON u.id=$3 AND u.realm_id=r.id AND u.role<>600
              WHERE c.id=$1 AND c.realm_id=$2 FOR NO KEY UPDATE OF c NOWAIT",
            &[&id, &realm, &actor],
        ).await {
            Ok(row) => row,
            Err(error) if error.code() == Some(&SqlState::LOCK_NOT_AVAILABLE) => return Ok(None),
            Err(error) => return Err(error),
        };
        let Some(row) = row else { return Ok(None) };
        let manage: i64 = row.try_get("can_administer_channel_group_id")?;
        let topic: i64 = row.try_get("can_set_topics_policy_group_id")?;
        let mut allowed = write.is_administrator();
        let mut topics_allowed = allowed;
        for row in tx
            .query(&postgres_sql(RECURSIVE_GROUP_IDS_SQL), &[&actor])
            .await?
        {
            let id: i64 = row.try_get(0)?;
            allowed |= id == manage;
            topics_allowed |= id == topic;
        }
        if !allowed {
            return Ok(None);
        }
        let recipient: i32 = row.try_get("recipient_id")?;
        let private: bool = row.try_get("invite_only")?;
        let web: bool = row.try_get("is_web_public")?;
        let notifications: bool = row.try_get("send_channel_events_messages")?;
        let default: bool = row.try_get("is_default")?;
        let name: &str = row.try_get("name")?;
        let mut events = Vec::new();
        let mut icon = None;
        match self {
            Self::Archive { .. } => {
                if row.try_get::<_, bool>("deactivated")?
                    || (private && web)
                    || notifications
                    || default
                    || row.try_get::<_, bool>("announcement")?
                    || row.try_get::<_, bool>("in_default_group")?
                {
                    return Ok(None);
                }
                tx.execute(
                    "UPDATE zulip.zerver_stream SET deactivated=true WHERE id=$1",
                    &[&id],
                )
                .await?;
                tx.execute("UPDATE zulip.zerver_channelemailaddress SET deactivated=true WHERE realm_id=$1 AND channel_id=$2", &[&realm, &id]).await?;
                if !private {
                    tx.execute(
                        "UPDATE zulip.zerver_attachment a SET is_realm_public=NULL,
                                is_web_public=CASE WHEN $2 THEN NULL ELSE a.is_web_public END
                         WHERE EXISTS(SELECT 1 FROM zulip.zerver_attachment_messages link
                                      JOIN zulip.zerver_message m ON m.id=link.message_id
                                      WHERE link.attachment_id=a.id AND m.recipient_id=$1)",
                        &[&recipient, &web],
                    )
                    .await?;
                    tx.execute(
                        "UPDATE zulip.zerver_archivedattachment a SET is_realm_public=NULL,
                                is_web_public=CASE WHEN $2 THEN NULL ELSE a.is_web_public END
                         WHERE EXISTS(SELECT 1 FROM zulip.zerver_archivedattachment_messages link
                                      JOIN zulip.zerver_archivedmessage m ON m.id=link.archivedmessage_id
                                      WHERE link.archivedattachment_id=a.id AND m.recipient_id=$1)",
                        &[&recipient, &web],
                    ).await?;
                }
                audit(tx, realm, actor, id, 602, json!({})).await?;
                events.push(
                    json!({"type":"stream", "op":"update", "property":"is_archived", "stream_id":id,
                                   "name":name, "value":true}),
                );
                events.push(
                    json!({"type":"stream", "op":"delete", "streams":[{"stream_id":id}],
                                  "stream_ids":[id], "for_archiving":true}),
                );
            }
            Self::DeleteIcon { .. } | Self::UploadIcon { .. } => {
                if row.try_get::<_, bool>("deactivated")? {
                    return Ok(None);
                }
                let old: Option<&str> = row.try_get("icon_key")?;
                let updated: Option<String> = if let Self::UploadIcon { data, .. } = self {
                    let raw = data.clone();
                    let Ok(Some([png])) = tokio::task::spawn_blocking(move || {
                        local_images::render(&raw, [local_images::Shape::Square(100)])
                    })
                    .await
                    else {
                        return Ok(None);
                    };
                    let key: String = tx.query_one(
                        "UPDATE zulip.zerver_stream SET icon_key=gen_random_uuid() WHERE id=$1 RETURNING icon_key::text",
                        &[&id],
                    ).await?.try_get(0)?;
                    icon = Some(IconUpload {
                        path: format!("channel-icons/{realm}/{id}/{key}.png"),
                        url: format!("/json/streams/{id}/icon?v={key}"),
                        png,
                    });
                    Some(key)
                } else {
                    if old.is_none() {
                        return Ok(Some(Prepared {
                            transaction: write.transaction,
                            events,
                            icon,
                            recipients: Vec::new(),
                        }));
                    }
                    tx.execute(
                        "UPDATE zulip.zerver_stream SET icon_key=NULL WHERE id=$1",
                        &[&id],
                    )
                    .await?;
                    None
                };
                audit(
                    tx,
                    realm,
                    actor,
                    id,
                    607,
                    json!({"1":old,"2":updated,"property":"icon_key"}),
                )
                .await?;
                let url = icon.as_ref().map(|icon| icon.url.as_str());
                events.push(
                    json!({"type":"stream","op":"update","property":"icon_url","stream_id":id,
                           "name":name,"value":url}),
                );
            }
            Self::Update { property, .. } => {
                let shared: bool = row.try_get("history_public_to_subscribers")?;
                if private
                    && (web
                        || default
                        || (!shared && !row.try_get::<_, bool>("protected_topics")?))
                    || !private && (!shared || row.try_get::<_, bool>("moderation")?)
                {
                    return Ok(None);
                }
                let prop = match property {
                    Property::Folder(folder) => {
                        if let Some(folder) = folder
                            && tx.query_opt("SELECT 1 FROM zulip.zerver_channelfolder WHERE realm_id=$1 AND id=$2", &[&realm, folder]).await?.is_none()
                        {
                            return Ok(None);
                        }
                        let old: Option<i64> = row.try_get("folder_id")?;
                        tx.execute(
                            "UPDATE zulip.zerver_stream SET folder_id=$2 WHERE id=$1",
                            &[&id, folder],
                        )
                        .await?;
                        audit(tx, realm, actor, id, 609, json!({"1":old, "2":folder})).await?;
                        ("folder_id", json!(folder), None)
                    }
                    Property::DefaultPush(value) => {
                        if !write.is_administrator() {
                            return Ok(None);
                        }
                        let old: bool = row.try_get("default_push_notifications")?;
                        if old == *value {
                            return Ok(Some(Prepared {
                                transaction: write.transaction,
                                events,
                                icon,
                                recipients: Vec::new(),
                            }));
                        }
                        tx.execute("UPDATE zulip.zerver_stream SET default_push_notifications=$2 WHERE id=$1", &[&id, value]).await?;
                        audit(
                            tx,
                            realm,
                            actor,
                            id,
                            607,
                            json!({"1":old, "2":value, "property":"default_push_notifications"}),
                        )
                        .await?;
                        ("default_push_notifications", json!(value), None)
                    }
                    Property::TopicPolicy(value, label) => {
                        if (*value != 1 && !topics_allowed) || notifications {
                            return Ok(None);
                        }
                        if *value == 4 && tx.query_opt(
                            "SELECT 1 FROM zulip.zerver_message WHERE realm_id=$1 AND recipient_id=$2 AND subject<>'' LIMIT 1",
                            &[&realm, &recipient],
                        ).await?.is_some() {
                            return Ok(None);
                        }
                        let old: i16 = row.try_get("topics_policy")?;
                        if old == *value {
                            return Ok(Some(Prepared {
                                transaction: write.transaction,
                                events,
                                icon,
                                recipients: Vec::new(),
                            }));
                        }
                        tx.execute(
                            "UPDATE zulip.zerver_stream SET topics_policy=$2 WHERE id=$1",
                            &[&id, value],
                        )
                        .await?;
                        audit(
                            tx,
                            realm,
                            actor,
                            id,
                            607,
                            json!({"1":old, "2":value, "property":"topics_policy"}),
                        )
                        .await?;
                        ("topics_policy", json!(label), None)
                    }
                    Property::Description(content, rendered) => {
                        if notifications || (!content.is_empty() && tx.query_opt(
                            "SELECT 1 FROM zulip.zerver_realmfilter WHERE realm_id=$1 LIMIT 1", &[&realm],
                        ).await?.is_some()) {
                            return Ok(None);
                        }
                        let old: &str = row.try_get("description")?;
                        tx.execute(
                            "UPDATE zulip.zerver_stream SET description=$2, rendered_description=$3 WHERE id=$1", &[&id, content, rendered],
                        ).await?;
                        audit(
                            tx,
                            realm,
                            actor,
                            id,
                            607,
                            json!({"1":old, "2":content, "property":"description"}),
                        )
                        .await?;
                        ("description", json!(content), Some(rendered))
                    }
                };
                let (property, value, rendered) = prop;
                let mut event = json!({"type":"stream", "op":"update", "property":property,
                                       "stream_id":id, "name":name, "value":value});
                if let Some(rendered) = rendered {
                    event["rendered_description"] = json!(rendered);
                }
                events.push(event);
            }
        }
        let permissions = [
            manage,
            row.try_get("can_subscribe_group_id")?,
            row.try_get("can_add_subscribers_group_id")?,
        ];
        let recipients = tx.query(
            "WITH RECURSIVE visible_groups(id) AS (
                 SELECT id FROM zulip.zerver_usergroup WHERE $3 AND id=ANY($5) AND realm_id=$1
                 UNION SELECT relationship.subgroup_id FROM zulip.zerver_groupgroupmembership relationship
                       JOIN visible_groups ON visible_groups.id=relationship.supergroup_id
             )
             SELECT u.id FROM zulip.zerver_userprofile u WHERE u.realm_id=$1 AND u.is_active
                 AND ($4 OR (NOT $3 AND u.role<>600) OR ($3 AND u.role IN (100,200))
                     OR EXISTS(SELECT 1 FROM zulip.zerver_subscription s WHERE s.user_profile_id=u.id AND s.active AND s.is_user_active AND s.recipient_id=$2)
                     OR (u.role<>600 AND EXISTS(SELECT 1 FROM zulip.zerver_usergroupmembership member
                                                JOIN visible_groups ON visible_groups.id=member.user_group_id
                                                WHERE member.user_profile_id=u.id)))
             ORDER BY u.id",
            &[&realm, &recipient, &private, &web, &&permissions[..]],
        ).await?.iter().map(|row| row.try_get(0)).collect::<Result<_, Error>>()?;
        Ok(Some(Prepared {
            transaction: write.transaction,
            events,
            icon,
            recipients,
        }))
    }
}

async fn audit(
    tx: &Transaction<'_>,
    realm: i32,
    actor: i32,
    id: i64,
    kind: i16,
    data: Value,
) -> Result<(), Error> {
    tx.execute(
        "INSERT INTO zulip.zerver_realmauditlog
            (realm_id,acting_user_id,event_type,event_time,extra_data,backfilled,modified_stream_id)
         VALUES ($1,$2,$3,clock_timestamp(),CAST($4 AS text)::jsonb,false,$5)",
        &[&realm, &actor, &kind, &data.to_string(), &id],
    )
    .await?;
    Ok(())
}

pub(super) fn upload_fallback(browser: bool) -> Response {
    let upstream = if browser {
        "@zulip_django_channel_icon_upload_web"
    } else {
        "@zulip_django_channel_icon_upload_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", upstream)],
    )
        .into_response()
}

pub(super) fn django_fallback(browser: bool, icon: bool) -> Response {
    let target = match (browser, icon) {
        (true, true) => "@zulip_django_channel_icon_delete_web",
        (false, true) => "@zulip_django_channel_icon_delete_api",
        (true, false) => "@zulip_django_channel_mutation_web",
        (false, false) => "@zulip_django_channel_mutation_api",
    };
    (StatusCode::NOT_IMPLEMENTED, [("x-accel-redirect", target)]).into_response()
}
