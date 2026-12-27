//! The database-backed portion of the realm registration payload.

use serde_json::{Value, json};
use tokio_postgres::Client;

use super::ApiError;

const PROPERTIES: &[&str] = &[
    "allow_message_editing",
    "avatar_changes_disabled",
    "default_avatar_source",
    "default_code_block_language",
    "default_language",
    "description",
    "digest_emails_enabled",
    "digest_weekday",
    "disallow_disposable_email_addresses",
    "email_changes_disabled",
    "emails_restricted_to_domains",
    "enable_guest_user_dm_warning",
    "enable_guest_user_indicator",
    "enable_read_receipts",
    "enable_reaction_notifications",
    "enable_spectator_access",
    "gif_rating_policy",
    "media_preview_size",
    "inline_image_preview",
    "inline_url_embed_preview",
    "invite_required",
    "jitsi_server_url",
    "message_content_allowed_in_email_notifications",
    "message_content_edit_limit_seconds",
    "message_content_delete_limit_seconds",
    "message_edit_history_visibility_policy",
    "move_messages_between_streams_limit_seconds",
    "move_messages_within_stream_limit_seconds",
    "message_retention_days",
    "expire_saved_messages",
    "name",
    "name_changes_disabled",
    "push_notifications_enabled",
    "require_e2ee_push_notifications",
    "require_unique_names",
    "send_channel_events_messages",
    "send_welcome_emails",
    "topics_policy",
    "video_chat_provider",
    "waiting_period_threshold",
    "want_advertise_in_communities_directory",
    "welcome_message_custom_text",
];

const GROUP_PROPERTIES: &[&str] = &[
    "create_multiuse_invite_group",
    "can_access_all_users_group",
    "can_add_subscribers_group",
    "can_add_custom_emoji_group",
    "can_create_bots_group",
    "can_create_groups",
    "can_create_public_channel_group",
    "can_create_private_channel_group",
    "can_create_web_public_channel_group",
    "can_create_write_only_bots_group",
    "can_delete_any_message_group",
    "can_delete_own_message_group",
    "can_invite_users_group",
    "can_manage_all_groups",
    "can_manage_billing_group",
    "can_mention_many_users_group",
    "can_move_messages_between_channels_group",
    "can_move_messages_between_topics_group",
    "can_resolve_topics_group",
    "can_set_delete_message_policy_group",
    "can_set_topics_policy_group",
    "can_summarize_topics_group",
    "direct_message_initiator_group",
    "direct_message_permission_group",
    "workplace_users_group",
];

const PROPERTIES_SQL: &str = "
    SELECT r.string_id, r.custom_upload_quota_gb,
           r.icon_source, r.icon_version, r.logo_source, r.logo_version,
           r.night_logo_source, r.night_logo_version,
           EXISTS(SELECT 1 FROM zulip.zerver_realmauthenticationmethod method
                  WHERE method.realm_id = r.id AND method.name = 'Email') AS email_auth,
           (SELECT jsonb_object_agg(key, value) FROM jsonb_each(to_jsonb(r))
             WHERE key = ANY($2::text[]))::text AS properties,
           (SELECT jsonb_object_agg(name, (to_jsonb(r) -> (name || '_id')))
            FROM unnest($3::text[]) name)::text AS permission_ids,
           extract(epoch FROM r.date_created)::double precision AS created,
           extract(epoch FROM r.demo_organization_scheduled_deletion_date)::double precision AS demo_deletion,
           extract(epoch FROM r.push_notifications_enabled_end_timestamp)::double precision AS push_expires,
           r.uuid::text AS uuid, r.org_type, r.plan_type, r.owner_full_content_access,
           r.moderation_request_channel_id, r.new_stream_announcements_stream_id,
           r.signup_announcements_stream_id, r.zulip_update_announcements_stream_id
    FROM zulip.zerver_realm AS r WHERE r.id = $1 AND NOT r.deactivated";

const GROUP_SQL: &str = "
    SELECT g.id, CASE WHEN n.usergroup_ptr_id IS NOT NULL THEN to_jsonb(g.id) ELSE
        jsonb_build_object(
            'direct_members', ARRAY(SELECT m.user_profile_id FROM zulip.zerver_usergroupmembership m
                JOIN zulip.zerver_userprofile u ON u.id = m.user_profile_id
                WHERE m.user_group_id = g.id AND u.is_active ORDER BY m.user_profile_id),
            'direct_subgroups', ARRAY(SELECT m.subgroup_id FROM zulip.zerver_groupgroupmembership m
                WHERE m.supergroup_id = g.id ORDER BY m.subgroup_id))
        END::text
    FROM zulip.zerver_usergroup g
    LEFT JOIN zulip.zerver_namedusergroup n ON n.usergroup_ptr_id = g.id
    WHERE g.realm_id = $1 AND g.id = ANY($2::bigint[])";

pub(super) async fn add(
    state: &mut Value,
    database: &Client,
    realm: i32,
    realm_url: &str,
    max_message_length: usize,
) -> Result<(), ApiError> {
    let row = database
        .query_opt(PROPERTIES_SQL, &[&realm, &PROPERTIES, &GROUP_PROPERTIES])
        .await?
        .ok_or(ApiError::DeactivatedRealm)?;
    let defaults: serde_json::Map<String, Value> =
        serde_json::from_str(include_str!("../../../data/realm_bootstrap.json"))
            .expect("bundled realm bootstrap data is valid JSON");
    state
        .as_object_mut()
        .expect("registration snapshot is an object")
        .extend(defaults);
    let properties: serde_json::Map<String, Value> =
        serde_json::from_str(row.try_get("properties")?).map_err(ApiError::database_unavailable)?;
    for (name, value) in properties {
        state[&format!("realm_{name}")] = value;
    }
    let permissions: std::collections::BTreeMap<&str, i64> =
        serde_json::from_str(row.try_get("permission_ids")?)
            .map_err(ApiError::database_unavailable)?;
    let ids: Vec<_> = permissions.values().copied().collect();
    let values = database.query(GROUP_SQL, &[&realm, &ids]).await?;
    let mut groups = std::collections::HashMap::with_capacity(values.len());
    for value in values {
        let setting: Value =
            serde_json::from_str(value.try_get(1)?).map_err(ApiError::database_unavailable)?;
        groups.insert(value.try_get::<_, i64>(0)?, setting);
    }
    for (name, id) in permissions {
        state[&format!("realm_{name}")] = groups
            .get(&id)
            .ok_or(ApiError::DatabaseUnavailable)?
            .clone();
    }
    let editing = match state["realm_message_edit_history_visibility_policy"].as_i64() {
        Some(1) => "all",
        Some(2) => "moves",
        Some(3) => "none",
        _ => return Err(ApiError::DatabaseUnavailable),
    };
    state["realm_message_edit_history_visibility_policy"] = editing.into();
    state["realm_allow_edit_history"] = (editing != "none").into();
    let mandatory_topics = match state["realm_topics_policy"].as_i64() {
        Some(2) => false,
        Some(3) => true,
        _ => return Err(ApiError::DatabaseUnavailable),
    };
    state["realm_topics_policy"] = if mandatory_topics {
        "disable_empty_topic"
    } else {
        "allow_empty_topic"
    }
    .into();
    state["realm_mandatory_topics"] = mandatory_topics.into();
    state["realm_uuid"] = row.try_get::<_, &str>("uuid")?.into();
    state["realm_date_created"] = json!(row.try_get::<_, f64>("created")?);
    state["realm_org_type"] = row.try_get::<_, i16>("org_type")?.into();
    state["realm_plan_type"] = row.try_get::<_, i16>("plan_type")?.into();
    state["realm_owner_full_content_access"] =
        row.try_get::<_, bool>("owner_full_content_access")?.into();
    state["realm_push_notifications_enabled_end_timestamp"] =
        json!(row.try_get::<_, Option<f64>>("push_expires")?);
    if let Some(timestamp) = row.try_get::<_, Option<f64>>("demo_deletion")? {
        state["demo_organization_scheduled_deletion_date"] = json!(timestamp);
    }
    for field in [
        "moderation_request_channel_id",
        "new_stream_announcements_stream_id",
        "signup_announcements_stream_id",
        "zulip_update_announcements_stream_id",
    ] {
        state[&format!("realm_{field}")] =
            row.try_get::<_, Option<i64>>(field)?.unwrap_or(-1).into();
    }
    let plan: i16 = row.try_get("plan_type")?;
    state["zulip_plan_is_not_limited"] = (plan != 2).into();
    let quota: Option<i32> = row.try_get("custom_upload_quota_gb")?;
    state["realm_upload_quota_mib"] = json!(
        quota
            .or(match plan {
                2 => Some(5),
                4 => Some(50),
                _ => None,
            })
            .map(|quota| i64::from(quota) * 1024)
    );
    state["max_file_upload_size_mib"] = if plan == 2 { 10 } else { 100 }.into();
    state["max_message_length"] = max_message_length.into();
    state["realm_url"] = realm_url.into();
    state["realm_uri"] = realm_url.into();
    let origin: axum::http::Uri = realm_url.parse().map_err(ApiError::database_unavailable)?;
    let host = origin.host().ok_or(ApiError::DatabaseUnavailable)?;
    state["realm_bot_domain"] = host.into();
    let email_auth: bool = row.try_get("email_auth")?;
    state["realm_authentication_methods"] =
        json!({"Email": {"enabled": email_auth, "available": true}});
    state["realm_email_auth_enabled"] = email_auth.into();
    state["realm_password_auth_enabled"] = email_auth.into();
    state["realm_presence_disabled"] = false.into();
    let icon_source: &str = row.try_get("icon_source")?;
    state["realm_icon_source"] = icon_source.into();
    state["realm_icon_url"] = super::super::realm_assets::icon_url(
        realm,
        row.try_get("string_id")?,
        icon_source,
        i32::from(row.try_get::<_, i16>("icon_version")?),
        false,
        "/static/images/default-avatar.png?version=0",
        "/user_avatars/",
    )
    .into();
    for (column, field, asset) in [
        ("logo", "realm_logo", "logo"),
        ("night_logo", "realm_night_logo", "night_logo"),
    ] {
        let source_column = format!("{column}_source");
        let version_column = format!("{column}_version");
        let source: &str = row.try_get(source_column.as_str())?;
        let version: i16 = row.try_get(version_column.as_str())?;
        let href = if plan != 2 && source == "U" {
            format!("/user_avatars/{realm}/realm/{asset}.png?version={version}")
        } else {
            "/static/images/logo/zulip-org-logo.svg?version=0".into()
        };
        state[&format!("{field}_source")] = source.into();
        state[&format!("{field}_url")] = href.into();
    }
    state["giphy_api_key"] = "".into();
    state["klipy_api_key"] = "".into();
    state["tenor_api_key"] = "".into();
    state["realm_embedded_bots"] = json!([]);
    state["realm_incoming_webhook_bots"] = json!([]);
    state["server_avatar_changes_disabled"] = false.into();
    state["server_name_changes_disabled"] = false.into();
    state["server_can_summarize_topics"] = false.into();
    state["server_google_meet_app_internal"] = false.into();
    state["server_needs_upgrade"] = false.into();
    state["server_web_public_streams_enabled"] = false.into();
    state["settings_send_digest_emails"] = false.into();
    state["realm_digest_emails_enabled"] = false.into();
    state["server_emoji_data_url"] = "/static/generated/emoji/emoji_api.json".into();
    state["server_jitsi_server_url"] = "https://meet.jit.si".into();
    state["jitsi_server_url"] = state["realm_jitsi_server_url"]
        .as_str()
        .unwrap_or("https://meet.jit.si")
        .into();
    Ok(())
}
