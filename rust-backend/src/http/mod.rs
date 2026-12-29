use std::{
    collections::{HashMap, HashSet},
    error::Error,
    num::NonZeroU32,
    path::Path,
    sync::Arc,
};

use axum::{
    Extension, Router,
    extract::DefaultBodyLimit,
    routing::{delete, get, patch, post},
};
pub use csrf::WebPostScheme;
pub use doc_permalinks::deployment_redirect_router;
pub use rate_limit::ClientIpSource;
pub use remote_sso_start::localized_router as localized_remote_sso_start_router;

mod accept;
mod activity;
pub mod alert_words;
pub mod api_jwt;
mod api_key_write;
mod attachment_delete;
mod attachment_native_file_response;
pub mod attachment_upload;
mod attachment_url;
mod attachments;
pub mod bot_create;
mod bot_reads;
mod bot_storage;
pub mod browser_external_auth;
mod browser_handoff;
mod browser_ldap;
pub mod browser_login;
pub mod browser_redirect;
mod channel_create_write;
pub mod channel_details;
mod channel_email;
mod channel_mutation_write;
pub mod channel_read_cleanup;
pub mod dev_api_key;
pub mod dev_user_list;
mod device_write;
mod push_registration_write;
mod push_token_write;
mod thumbnail_read;
pub mod thumbnail_worker;
pub use channel_email::ChannelEmailConfig;
mod channel_folder_write;
mod channel_folders;
pub mod channel_icon;
mod channel_id;
mod channel_inactivity;
mod channel_members;
mod channel_metadata;
mod channel_send;
mod channel_topics;
mod compatibility;
pub mod csp_report;
mod csrf;
mod custom_profile_fields;
pub(crate) mod database;
mod default_channels_write;
mod dm_pin;
mod dm_recipient;
mod doc_permalinks;
mod draft_writes;
mod drafts;
mod email_domain_policy;
mod emoji_request;
mod export_consents;
mod form;
mod full_member_maintenance;
mod group_create_write;
mod group_deactivate_write;
#[doc(hidden)]
pub mod group_detail_request;
#[doc(hidden)]
pub mod group_listing_request;
mod group_membership_write;
mod group_metadata_write;
mod group_permission_write;
mod group_subgroups_write;
#[doc(hidden)]
pub mod invitation_reads;
mod invitation_write;
mod linkifiers;
#[cfg(unix)]
mod llms_txt;
mod locale;
pub mod logout;
mod message_access;
mod message_alert_words;
mod message_content_write;
mod message_delete_write;
mod message_fetch_read;
mod message_flag_write;
mod message_history;
mod message_interaction_write;
mod message_read_all;
mod message_read_write;
mod message_render;
mod message_report;
mod message_send;
pub mod message_summary;
mod message_thumbnail_preview;
mod multiuse_invite_write;
mod website_preview_metadata;
mod welcome_message;
pub use message_send::MessageSendCache;
mod message_unread_details;
mod muted_user_write;
mod narrow_matches;
mod navigation_views;
#[doc(hidden)]
pub mod own_profile;
#[doc(hidden)]
pub mod own_profile_presentation;
mod own_subscription_write;
pub mod peer_profile_card;
mod persisted_send;
mod presence_write;
mod profile_data_write;
pub use presence_write::PresenceWritePolicy;
mod avatar_reset;
mod avatar_upload;
mod bigbluebutton_link;
mod bot_settings_write;
pub mod event_register;
mod generated_avatar;
mod invite_create;
pub mod invite_resend;
pub mod local_images;
mod local_storage;
pub mod native_inbound_email;
pub mod native_ldap_avatars;
pub mod native_ldap_emails;
pub mod native_ldap_groups;
pub mod native_ldap_lifecycle;
pub mod native_ldap_names;
pub mod native_outgoing_webhooks;
mod native_website_drafts;
pub mod native_website_previews;
pub mod oauth_video_call;
pub mod onboarding_write;
pub mod password_api_key;
mod password_reset_link;
mod profile_field_write;
#[doc(hidden)]
#[cfg(unix)]
pub mod public_pages;
pub mod public_settings;
pub mod push_e2ee_test;
mod push_secret_box;
pub mod push_test;
mod rate_limit;
mod read_message;
mod read_receipts;
pub mod readiness;
pub mod realm_asset_upload;
mod realm_asset_write;
#[doc(hidden)]
pub mod realm_assets;
mod realm_cache;
pub mod realm_deactivate;
mod realm_domain_write;
mod realm_domains;
mod realm_emoji;
mod realm_emoji_upload;
mod realm_emoji_write;
mod realm_export_delete;
mod realm_export_write;
mod realm_exports;
pub mod realm_import_status;
mod realm_linkifier_write;
mod realm_playgrounds;
pub mod realm_presence;
pub mod realm_selector;
mod realm_settings_write;
#[doc(hidden)]
pub mod realm_subdomain_response;
mod realm_user_defaults_write;
mod realm_write;
pub mod registration_transfer;
mod reminder_write;
pub mod remote_push_registration;
mod remote_sso_start;
pub mod root_password_reset;
#[cfg(unix)]
mod saml_metadata;
mod saved_snippets;
mod scheduled_attachments;
pub mod scheduled_delivery;
#[cfg(unix)]
pub mod social_auth_start;
pub mod user_create;
mod user_create_channel;
mod user_create_guest_peers;
mod user_create_history;
mod user_create_profile;
mod user_deactivate;
mod user_name_write;
mod user_reactivate;
pub mod video_call_create;
pub use crate::scheduled_emoji::ScheduledEmoji;
use crate::{scheduled_body, scheduled_emoji, scheduled_mentions};
mod scheduled_bot_alert;
mod scheduled_messages;
mod scheduled_parameters;
pub(crate) mod scheduled_permissions;
mod scheduled_previews;
mod scheduled_recipients;
pub use scheduled_bot_alert::BotAlertConfig;
mod scheduled_write;
#[cfg(unix)]
pub mod scim_reads;
mod self_hosted_billing;
mod session;
pub mod single_presence;
mod soft_deactivation;
mod subscribed_channels;
mod subscription_status;
mod subscription_write;
mod topic_delete_write;
mod tornado_routing;
mod typing_write;
mod unicode_lowercase;
pub use unicode_lowercase::UnicodeLowercase;
mod user_agent;
pub mod user_directory;
mod user_reads;
mod user_settings_write;
mod user_status_read;
mod user_status_write;
mod user_topics;
mod visible_target;

pub fn router(locale_dir: &Path) -> Result<Router, Box<dyn Error>> {
    Ok(compatibility_router(locale::Locales::load(locale_dir)?))
}

pub struct UserReadConfig<'a> {
    pub database: &'a str,
    pub native_events_secret: Option<&'a Path>,
    pub native_missed_email: bool,
    pub external_host: &'a str,
    pub emoji_url_base: Option<&'a str>,
    pub user_group_read_pilot: bool,
    pub user_group_detail_read_pilot: bool,
    pub user_group_membership_read_pilot: bool,
    pub channel_id_read_pilot: bool,
    pub channel_email: Option<ChannelEmailConfig>,
    pub user_status_read_pilot: bool,
    pub user_status_writes: bool,
    pub user_status_emoji: Option<Arc<ScheduledEmoji>>,
    pub presence_writes: Option<PresenceWritePolicy>,
    pub own_profile_rehearsal: Option<own_profile::ProfileReadRehearsal>,
    pub peer_profile_rehearsal: Option<own_profile::ProfileReadRehearsal>,
    pub peer_email_rehearsal: Option<peer_profile_card::EmailRehearsal>,
    pub directory_rehearsal: Option<user_directory::Rehearsal>,
    pub channel_icon_rehearsal: Option<channel_icon::Rehearsal>,
    pub presence_rehearsal: Option<single_presence::PresenceRehearsal>,
    pub realm_presence_rehearsal: Option<realm_presence::Rehearsal>,
    pub own_subscription_threshold: Option<i64>,
    pub own_subscription_write_limit: Option<usize>,
    pub subscription_status_read_pilot: bool,
    pub subscription_writes: bool,
    pub subscribed_channels_read_pilot: bool,
    pub channel_members_read_pilot: bool,
    pub channel_details_read_pilot: bool,
    pub channel_list_read_pilot: bool,
    pub read_receipts_read_pilot: bool,
    pub message_flag_writes: bool,
    pub message_read_mobile_shards: Option<NonZeroU32>,
    pub message_history_read_pilot: bool,
    pub message_read_one: bool,
    pub message_content_writes: bool,
    pub message_delete_mobile_shards: Option<NonZeroU32>,
    pub message_narrow_matches: bool,
    pub message_fetch_read: bool,
    pub message_summary: Option<message_summary::Policy>,
    pub self_hosted_billing_without_bouncer: bool,
    pub self_hosted_billing_redirect_without_2fa: bool,
    pub bot_read_pilot: bool,
    pub export_consents_read_pilot: bool,
    pub local_export_origins: HashMap<i32, String>,
    pub realm_export_queue: Option<&'static str>,
    pub local_export_delete_root: Option<&'a Path>,
    pub attachment_delete_config: Option<&'a Path>,
    pub attachment_upload: Option<attachment_upload::Config>,
    pub realm_domain_writes: bool,
    pub realm_user_default_writes: bool,
    pub device_writes: bool,
    pub local_push_token_writes: bool,
    pub push_test_policy: Option<push_test::Policy>,
    pub push_e2ee_test_policy: Option<push_e2ee_test::Policy>,
    pub api_jwt_policy: Option<api_jwt::Policy>,
    pub password_api_key_policy: Option<password_api_key::Policy>,
    pub ldap_policy: Option<(&'a Path, &'a str)>,
    pub dev_api_key_policy: Option<dev_api_key::Policy>,
    pub bot_create_policy: Option<bot_create::Policy>,
    pub user_create_policy: Option<user_create::Policy>,
    pub push_registration_mobile_shards: Option<NonZeroU32>,
    pub group_metadata_writes: bool,
    pub group_subgroups_writes: bool,
    pub group_deactivate_writes: bool,
    pub group_create_writes: bool,
    pub channel_create_writes: bool,
    pub channel_mutation_writes: bool,
    pub attachment_urls: bool,
    pub thumbnail_readiness: Option<crate::thumbnail_status::ThumbnailReadinessConfig>,
    pub group_membership_writes: bool,
    pub realm_playground_writes: bool,
    pub channel_folder_writes: bool,
    pub profile_field_writes: bool,
    pub profile_data_writes: bool,
    pub typing_channel_limit: Option<u32>,
    pub realm_asset_policy: Option<realm_assets::Policy>,
    pub bigbluebutton_links: bool,
    pub video_call_policy: Option<video_call_create::Policy>,
    pub oauth_video_call_policy: Option<oauth_video_call::Policy>,
    pub event_register_policy: Option<event_register::Policy>,
    pub realm_deactivate_policy: Option<realm_deactivate::Policy>,
    pub onboarding_write_policy: Option<onboarding_write::Policy>,
    pub user_deactivation_cache_manifest: Option<&'a Path>,
    pub user_deactivation_session_cache_prefix: Option<&'a str>,
    pub user_reactivation_cache_manifest: Option<&'a Path>,
    pub bot_settings_cache_manifest: Option<&'a Path>,
    pub realm_settings_cache_manifest: Option<&'a Path>,
    pub realm_asset_upload: Option<realm_asset_upload::Config>,
    pub realm_asset_cache_manifest: Option<&'a Path>,
    pub user_name_cache_manifest: Option<&'a Path>,
    pub avatar_upload: Option<local_images::Config>,
    pub channel_icon_upload: Option<local_images::Config>,
    pub avatar_upload_cache_manifest: Option<&'a Path>,
    pub avatar_reset_cache_manifest: Option<&'a Path>,
    pub avatar_changes_disabled: bool,
    pub invite_resend_policy: Option<invite_resend::Policy>,
    pub invitation_policy: Option<public_settings::BrandingPolicy>,
    pub invitation_writes: bool,
    pub multiuse_invite_default_minutes: Option<i32>,
    pub channel_topics_lowercase_file: Option<&'a Path>,
    pub rate_limit: Option<RateLimitConfig<'a>>,
    pub activity: Option<ActivityConfig<'a>>,
    pub alert_word_cache_manifest: Option<&'a Path>,
    pub linkifier_cache_manifest: Option<&'a Path>,
    pub realm_emoji_upload: Option<local_images::Config>,
    pub realm_emoji_cache_manifest: Option<&'a Path>,
    pub user_settings_cache_manifest: Option<&'a Path>,
    pub native_web_package: Option<&'a Path>,
    pub native_signup: bool,
    pub api_key_cache_manifest: Option<&'a Path>,
    pub muted_user_cache_manifest: Option<&'a Path>,
    pub default_channels_writes: bool,
    pub message_interaction_cache_manifest: Option<&'a Path>,
    pub alert_word_lowercase_file: Option<&'a Path>,
    pub alert_word_posts: bool,
    pub draft_deletes: bool,
    pub draft_writes: Option<DraftWriteConfig>,
    pub dm_pin_writes: bool,
    pub user_topic_writes: bool,
    pub reminder_deletes: bool,
    pub scheduled_message_deletes: bool,
    pub scheduled_message_reschedules: bool,
    pub scheduled_writes: Option<ScheduledWriteConfig>,
    pub bot_storage_deletes: bool,
    pub bot_storage_size_limit: Option<u64>,
    pub navigation_view_posts: bool,
    pub navigation_view_details: bool,
    pub session: Option<SessionConfig<'a>>,
    pub web_post_scheme: Option<WebPostScheme>,
    pub saved_snippet_max_content_length: Option<usize>,
}

#[derive(Clone)]
pub struct ScheduledWriteConfig {
    pub alert_word_lowercase: Option<Arc<UnicodeLowercase>>,
    pub native_outgoing_webhooks: bool,
    pub native_embedded_bots: bool,
    pub native_website_previews: bool,
    pub message_writes: bool,
    pub render_preview: bool,
    pub send_cache: Option<MessageSendCache>,
    pub welcome_bot: Option<String>,
    pub message_report_bot: Option<String>,
    pub bot_alerts: Option<Arc<BotAlertConfig>>,
    pub max_message_length: usize,
    pub reminder_note_limit: Option<usize>,
    pub inline_image_preview: Option<bool>,
    pub video_preview_proxy: Option<Arc<crate::markdown_media::VideoPreviewProxy>>,
    pub channels: bool,
    pub cross_realm_bot_emails: Option<Arc<HashSet<String>>>,
    pub realm_urls: Arc<HashMap<i32, String>>,
    pub emoji: Option<Arc<ScheduledEmoji>>,
}

impl ScheduledWriteConfig {
    fn validate(&self) -> Result<(), Box<dyn Error>> {
        if let Some(cache) = &self.send_cache {
            cache.validate()?;
            if self.realm_urls.is_empty() {
                return Err("Sending messages requires ZULIP_RUST_SCHEDULED_REALM_URLS".into());
            }
        }
        if let Some(alerts) = &self.bot_alerts {
            alerts.validate()?;
        }
        for origin in self.realm_urls.values() {
            let Some(("https" | "http", host)) = origin.split_once("://") else {
                return Err("Expected HTTP(S) origins in ZULIP_RUST_SCHEDULED_REALM_URLS".into());
            };
            let authority: axum::http::uri::Authority = host.parse()?;
            if host.contains('@')
                || !authority.host().split('.').all(user_reads::valid_label)
                || (host.contains(':') && authority.port_u16().is_none())
            {
                return Err("Invalid scheduled message realm host".into());
            }
        }
        Ok(())
    }
}

pub struct DraftWriteConfig {
    pub posts: bool,
    pub patches: bool,
    pub max_message_length: usize,
    pub cross_realm_bot_emails: HashSet<String>,
}

pub struct SessionConfig<'a> {
    pub secret_file: &'a Path,
    pub backends: &'a str,
    pub cookie_name: &'a str,
    pub csrf_cookie_name: &'a str,
}

#[derive(Clone, Copy)]
pub struct RateLimitConfig<'a> {
    pub url: &'a str,
    pub key_prefix: &'a str,
    pub rules: &'a str,
    pub client_ip_source: ClientIpSource,
    pub debug_rate_limiting: bool,
}

#[derive(Clone, Copy)]
pub struct ActivityConfig<'a> {
    pub url: &'a str,
    pub shards: u32,
    pub tornado_routing_file: Option<&'a Path>,
}

pub async fn router_with_user_reads(
    locale_dir: &Path,
    config: UserReadConfig<'_>,
) -> Result<Router, Box<dyn Error>> {
    router_with_signup_policy(locale_dir, config, Vec::new()).await
}

pub async fn router_with_signup_policy(
    locale_dir: &Path,
    config: UserReadConfig<'_>,
    external_signup: Vec<browser_external_auth::OidcSignupPolicy>,
) -> Result<Router, Box<dyn Error>> {
    let locales = locale::Locales::load(locale_dir)?;
    let browser_enabled = config.session.is_some();
    let local_billing = config.self_hosted_billing_without_bouncer;
    let local_billing_redirect = config.self_hosted_billing_redirect_without_2fa;
    if local_billing_redirect && !local_billing {
        return Err(
            "The self-hosted billing redirect requires the no-bouncer billing pilot".into(),
        );
    }
    if local_billing
        && (!browser_enabled || config.activity.is_none() || config.rate_limit.is_none())
    {
        return Err("Self-hosted billing requires Django sessions, RabbitMQ and Redis".into());
    }
    let bigbluebutton_links = config.bigbluebutton_links;
    let video_call_writes = config.video_call_policy.is_some();
    let oauth_video_call_writes = config.oauth_video_call_policy.is_some();
    let event_register = config.event_register_policy.is_some();
    let realm_deactivates = config.realm_deactivate_policy.is_some();
    let onboarding_writes = config.onboarding_write_policy.is_some();
    if realm_deactivates
        && (config.session.is_none() || config.user_deactivation_cache_manifest.is_none())
    {
        return Err(
            "Realm deactivation requires the Django session and deactivation cache settings".into(),
        );
    }
    if bigbluebutton_links && !browser_enabled {
        return Err("BigBlueButton links require the Django signing key".into());
    }
    let realm_asset_reads = config.realm_asset_policy.is_some();
    let bot_settings_writes = config.bot_settings_cache_manifest.is_some();
    if bot_settings_writes && config.own_profile_rehearsal.is_none() {
        return Err("Bot settings writes require ZULIP_RUST_OWN_PROFILE_PILOT_DIR".into());
    }
    let user_deactivations = config.user_deactivation_cache_manifest.is_some();
    if user_deactivations
        && (!browser_enabled
            || !matches!(
                config.user_deactivation_session_cache_prefix,
                Some("" | "django.contrib.sessions.cached_db")
            ))
    {
        return Err(
            "User deactivation requires the Django signing key and session cache mode".into(),
        );
    }
    let user_reactivations = config.user_reactivation_cache_manifest.is_some();
    let invite_resends = config.invite_resend_policy.is_some();
    let invite_creates = config
        .invite_resend_policy
        .as_ref()
        .is_some_and(|policy| policy.initial_minutes().is_some());
    let realm_settings_writes = config.realm_settings_cache_manifest.is_some();
    let realm_asset_writes = config.realm_asset_cache_manifest.is_some();
    let realm_asset_upload_limits = config
        .realm_asset_upload
        .as_ref()
        .map(|asset| (asset.max_bytes(true), asset.max_bytes(false)));
    if realm_asset_upload_limits.is_some()
        && (!realm_asset_writes
            || config
                .realm_asset_policy
                .as_ref()
                .is_none_or(|policy| !policy.is_local()))
    {
        return Err("Realm image uploads require local realm asset and cache configuration".into());
    }
    let user_name_writes = config.user_name_cache_manifest.is_some();
    let avatar_uploads = config
        .avatar_upload
        .as_ref()
        .map(local_images::Config::body_limit);
    let channel_icon_uploads = config
        .channel_icon_upload
        .as_ref()
        .map(local_images::Config::body_limit);
    if avatar_uploads.is_some()
        && (config.avatar_upload_cache_manifest.is_none()
            || config
                .own_profile_rehearsal
                .as_ref()
                .is_none_or(|policy| policy.public_upload_root.is_some()))
    {
        return Err(
            "Avatar uploads require the cache manifest and local avatar profile policy".into(),
        );
    }
    let avatar_resets = config.avatar_reset_cache_manifest.is_some();
    if avatar_resets && config.own_profile_rehearsal.is_none() {
        return Err("Avatar resets require the profile presentation policy".into());
    }
    if realm_asset_writes && !realm_asset_reads {
        return Err("Realm asset writes require the asset presentation policy".into());
    }
    if realm_asset_reads && !browser_enabled {
        return Err("Realm asset reads require signed Django sessions".into());
    }
    let user_group_read_pilot = config.user_group_read_pilot;
    if user_group_read_pilot && !browser_enabled {
        return Err("User-group read pilot requires signed Django sessions".into());
    }
    let user_group_detail_read_pilot = config.user_group_detail_read_pilot;
    if user_group_detail_read_pilot && !browser_enabled {
        return Err("User-group detail read pilot requires signed Django sessions".into());
    }
    let user_group_membership_read_pilot = config.user_group_membership_read_pilot;
    if user_group_membership_read_pilot && !browser_enabled {
        return Err("User-group membership read pilot requires signed Django sessions".into());
    }
    let channel_id_read_pilot = config.channel_id_read_pilot;
    let channel_email_enabled = config.channel_email.is_some();
    if channel_id_read_pilot && !browser_enabled {
        return Err("Channel ID read pilot requires signed Django sessions".into());
    }
    let own_subscriptions = config.own_subscription_threshold.is_some();
    let own_subscription_writes = config.own_subscription_write_limit.is_some();
    if own_subscriptions && !browser_enabled {
        return Err("Own-subscriptions rehearsal requires signed Django sessions".into());
    }
    let realm_presence_rehearsal = config.realm_presence_rehearsal.is_some();
    if realm_presence_rehearsal && !browser_enabled {
        return Err("Realm presence rehearsal requires signed Django sessions".into());
    }
    let presence_rehearsal = config.presence_rehearsal.is_some();
    if presence_rehearsal && !browser_enabled {
        return Err("Presence rehearsal requires signed Django sessions".into());
    }
    let channel_icon_rehearsal = config.channel_icon_rehearsal.is_some();
    if channel_icon_rehearsal && !browser_enabled {
        return Err("Channel icon rehearsal requires signed Django sessions".into());
    }
    let directory_rehearsal = config.directory_rehearsal.is_some();
    if directory_rehearsal && !browser_enabled {
        return Err("Directory rehearsal requires signed Django sessions".into());
    }
    let peer_profile_rehearsal =
        config.peer_profile_rehearsal.is_some() || config.peer_email_rehearsal.is_some();
    if peer_profile_rehearsal && !browser_enabled {
        return Err("Peer profile rehearsal requires signed Django sessions".into());
    }
    let own_profile_rehearsal = config.own_profile_rehearsal.is_some();
    if own_profile_rehearsal && !browser_enabled {
        return Err("Own profile rehearsal requires signed Django sessions".into());
    }
    let user_status_read_pilot = config.user_status_read_pilot;
    let user_status_writes = config.user_status_writes;
    let presence_writes = config.presence_writes.is_some();
    let channel_folder_writes = config.channel_folder_writes;
    let profile_field_writes = config.profile_field_writes;
    let profile_data_writes = config.profile_data_writes;
    let typing_writes = config.typing_channel_limit.is_some();
    if user_status_read_pilot && !browser_enabled {
        return Err("User status read pilot requires signed Django sessions".into());
    }
    let subscription_status_read_pilot = config.subscription_status_read_pilot;
    let subscription_writes = config.subscription_writes;
    let invitation_writes = config.invitation_writes;
    let multiuse_invite_writes = config.multiuse_invite_default_minutes.is_some();
    let message_flag_writes = config.message_flag_writes;
    let message_read_writes = config.message_read_mobile_shards.is_some();
    let muted_user_writes = config.muted_user_cache_manifest.is_some();
    let default_channels_writes = config.default_channels_writes;
    let message_interaction_writes = config.message_interaction_cache_manifest.is_some();
    if muted_user_writes && !message_read_writes {
        return Err("Muting users requires ZULIP_RUST_MESSAGE_READ_MOBILE_SHARDS".into());
    }
    if subscription_status_read_pilot && !browser_enabled {
        return Err("Subscription status read pilot requires signed Django sessions".into());
    }
    let subscribed_channels_read_pilot = config.subscribed_channels_read_pilot;
    if subscribed_channels_read_pilot && !browser_enabled {
        return Err("Subscribed channels read pilot requires signed Django sessions".into());
    }
    let channel_members_read_pilot = config.channel_members_read_pilot;
    if channel_members_read_pilot && !browser_enabled {
        return Err("Channel members read pilot requires signed Django sessions".into());
    }
    let channel_details_read_pilot = config.channel_details_read_pilot;
    if channel_details_read_pilot && !browser_enabled {
        return Err("Channel details read pilot requires signed Django sessions".into());
    }
    let channel_list_read_pilot = config.channel_list_read_pilot;
    if channel_list_read_pilot && !browser_enabled {
        return Err("Channel list read pilot requires signed Django sessions".into());
    }
    let read_receipts_read_pilot = config.read_receipts_read_pilot;
    if read_receipts_read_pilot && !browser_enabled {
        return Err("Read receipts read pilot requires signed Django sessions".into());
    }
    let invitation_reads = config.invitation_policy.is_some();
    if invitation_reads
        && (!browser_enabled || config.rate_limit.is_none() || config.activity.is_none())
    {
        return Err(
            "Invitation-list pilot requires signed sessions, rate limits and activity".into(),
        );
    }
    let export_consents_read_pilot = config.export_consents_read_pilot;
    if export_consents_read_pilot && !browser_enabled {
        return Err("Export consents read pilot requires signed Django sessions".into());
    }
    let realm_exports = !config.local_export_origins.is_empty();
    let realm_export_writes = config.realm_export_queue.is_some();
    let realm_export_deletes = config.local_export_delete_root.is_some();
    let attachment_deletes = config.attachment_delete_config.is_some();
    let attachment_upload_limit = config
        .attachment_upload
        .as_ref()
        .map(attachment_upload::Config::body_limit);
    if (realm_export_writes || realm_export_deletes) && !realm_exports {
        return Err("Realm export writes require configured local export origins".into());
    }
    let realm_domain_writes = config.realm_domain_writes;
    let realm_user_default_writes = config.realm_user_default_writes;
    let device_writes = config.device_writes;
    let local_push_token_writes = config.local_push_token_writes;
    let push_tests = config.push_test_policy.is_some();
    let encrypted_push_tests = config.push_e2ee_test_policy.is_some();
    if encrypted_push_tests && !push_tests {
        return Err("Encrypted push tests require the remote push bouncer settings".into());
    }
    let api_jwt = config.api_jwt_policy.is_some();
    let password_api_key = config.password_api_key_policy.is_some();
    let dev_api_key = config.dev_api_key_policy.is_some();
    let push_registration_writes = config.push_registration_mobile_shards.is_some();
    let group_metadata_writes = config.group_metadata_writes;
    let group_subgroups_writes = config.group_subgroups_writes;
    let group_deactivate_writes = config.group_deactivate_writes;
    let group_create_writes = config.group_create_writes;
    let channel_create_writes = config.channel_create_writes;
    let channel_mutation_writes = config.channel_mutation_writes;
    let attachment_urls = config.attachment_urls;
    let thumbnail_status = config.thumbnail_readiness.is_some();
    if attachment_urls && !browser_enabled {
        return Err("Temporary attachment URLs require the Django signing secret".into());
    }
    let group_membership_writes = config.group_membership_writes;
    let realm_playground_writes = config.realm_playground_writes;
    let linkifier_writes = config.linkifier_cache_manifest.is_some();
    let realm_emoji_writes = config.realm_emoji_cache_manifest.is_some();
    let realm_emoji_uploads = config
        .realm_emoji_upload
        .as_ref()
        .map(local_images::Config::body_limit);
    if realm_emoji_uploads.is_some()
        && (!realm_emoji_writes
            || config.emoji_url_base != Some("/user_avatars/")
            || config
                .own_profile_rehearsal
                .as_ref()
                .is_none_or(|profile| profile.public_upload_root.is_some()))
    {
        return Err(
            "Custom emoji uploads require local avatar configuration, cache and URL base".into(),
        );
    }
    let user_settings_writes = config.user_settings_cache_manifest.is_some();
    let api_key_writes = config.api_key_cache_manifest.is_some();
    if realm_exports
        && (!browser_enabled
            || !config
                .local_export_origins
                .values()
                .all(|origin| realm_exports::valid_origin(origin)))
    {
        return Err("Realm export reads require signed Django sessions and HTTP(S) origins".into());
    }
    let channel_topics = config.channel_topics_lowercase_file.is_some();
    let emoji_reads = config.emoji_url_base.is_some();
    let saved_snippet_writes = config.saved_snippet_max_content_length.is_some();
    let alert_word_writes = config.alert_word_lowercase_file.is_some();
    let alert_word_posts = config.alert_word_posts;
    let draft_deletes = config.draft_deletes;
    let draft_posts = config
        .draft_writes
        .as_ref()
        .is_some_and(|writes| writes.posts);
    let draft_patches = config
        .draft_writes
        .as_ref()
        .is_some_and(|writes| writes.patches);
    let reminder_deletes = config.reminder_deletes;
    let dm_pin_writes = config.dm_pin_writes;
    let user_topic_writes = config.user_topic_writes;
    let scheduled_message_deletes = config.scheduled_message_deletes;
    let scheduled_writes_enabled = config
        .scheduled_writes
        .as_ref()
        .is_some_and(|writes| writes.message_writes);
    let message_render_pilot = config
        .scheduled_writes
        .as_ref()
        .is_some_and(|writes| writes.render_preview);
    let message_sends = config
        .scheduled_writes
        .as_ref()
        .is_some_and(|writes| writes.send_cache.is_some());
    let welcome_messages = config
        .scheduled_writes
        .as_ref()
        .is_some_and(|writes| writes.welcome_bot.is_some());
    let user_creates = config.user_create_policy.is_some();
    let message_reports = config
        .scheduled_writes
        .as_ref()
        .is_some_and(|writes| writes.message_report_bot.is_some());
    if message_reports && !message_sends {
        return Err("Message reports require native message sending".into());
    }
    if welcome_messages && !message_sends {
        return Err("Welcome message testing requires the message send cache".into());
    }
    let message_history_read_pilot = config.message_history_read_pilot;
    let message_read_one = config.message_read_one;
    let message_content_writes = config.message_content_writes;
    let message_delete_writes = config.message_delete_mobile_shards.is_some();
    let message_narrow_matches = config.message_narrow_matches;
    let message_fetch_read = config.message_fetch_read;
    let message_summary_enabled = config.message_summary.is_some();
    if config
        .message_summary
        .as_ref()
        .is_some_and(message_summary::Policy::uses_native_renderer)
        && config.scheduled_writes.is_none()
    {
        return Err("Native message summaries require the message renderer".into());
    }
    let bot_read_pilot = config.bot_read_pilot;
    let bot_creates = config.bot_create_policy.is_some();
    let reminder_writes = config
        .scheduled_writes
        .as_ref()
        .is_some_and(|writes| writes.reminder_note_limit.is_some());
    let scheduled_message_reschedules =
        config.scheduled_message_reschedules || scheduled_writes_enabled;
    let bot_storage_deletes = config.bot_storage_deletes;
    let bot_storage_updates = config.bot_storage_size_limit.is_some();
    let navigation_view_posts = config.navigation_view_posts;
    let navigation_view_details = config.navigation_view_details;
    if alert_word_posts && !alert_word_writes {
        return Err("Alert-word POST requires ZULIP_RUST_ALERT_WORD_LOWERCASE_FILE".into());
    }
    let web_writes_enabled = config.web_post_scheme.is_some();
    let native_signup = config.native_signup;
    let native_welcome_mail = config
        .user_create_policy
        .as_ref()
        .is_some_and(user_create::Policy::supports_welcome_delivery);
    if !native_signup
        && config
            .invite_resend_policy
            .as_ref()
            .is_some_and(invite_resend::Policy::uses_native_mail)
    {
        return Err("Native invitation email requires native browser signup".into());
    }
    if native_signup
        && (!browser_enabled
            || !web_writes_enabled
            || !config
                .user_create_policy
                .as_ref()
                .is_some_and(user_create::Policy::public_signup_enabled))
    {
        return Err(
            "Native signup requires browser authentication and the native account policy".into(),
        );
    }

    if user_creates && !message_sends {
        return Err("User creation requires native message sending".into());
    }
    if web_writes_enabled
        && !(browser_enabled
            && (saved_snippet_writes
                || alert_word_writes
                || draft_deletes
                || draft_posts
                || draft_patches
                || dm_pin_writes
                || user_topic_writes
                || realm_domain_writes
                || realm_user_default_writes
                || device_writes
                || local_push_token_writes
                || push_tests
                || push_registration_writes
                || group_metadata_writes
                || api_key_writes
                || group_subgroups_writes
                || group_deactivate_writes
                || group_create_writes
                || channel_create_writes
                || channel_mutation_writes
                || attachment_urls
                || realm_export_writes
                || realm_export_deletes
                || bot_settings_writes
                || user_deactivations
                || user_reactivations
                || invite_resends
                || realm_settings_writes
                || realm_asset_upload_limits.is_some()
                || realm_asset_writes
                || user_name_writes
                || channel_icon_uploads.is_some()
                || avatar_uploads.is_some()
                || avatar_resets
                || attachment_deletes
                || attachment_upload_limit.is_some()
                || group_membership_writes
                || realm_playground_writes
                || linkifier_writes
                || realm_emoji_uploads.is_some()
                || realm_emoji_writes
                || user_settings_writes
                || subscription_writes
                || own_subscription_writes
                || invitation_writes
                || multiuse_invite_writes
                || message_flag_writes
                || message_read_writes
                || message_delete_writes
                || muted_user_writes
                || default_channels_writes
                || message_interaction_writes
                || user_status_writes
                || presence_writes
                || channel_folder_writes
                || profile_field_writes
                || profile_data_writes
                || typing_writes
                || reminder_deletes
                || scheduled_message_deletes
                || scheduled_message_reschedules
                || message_render_pilot
                || message_sends
                || user_creates
                || bot_creates
                || password_api_key
                || video_call_writes
                || oauth_video_call_writes
                || event_register
                || realm_deactivates
                || onboarding_writes
                || bot_storage_deletes
                || bot_storage_updates
                || navigation_view_posts
                || navigation_view_details))
    {
        return Err("Web writes require Django sessions and an enabled write route".into());
    }
    let native_events = config.native_events_secret.is_some();
    if native_events && event_register {
        return Err("Configure only one event registration service".into());
    }
    let user_reads =
        user_reads::UserReads::connect(config, locales.clone(), external_signup).await?;
    let channel_folder_read = get(user_reads::get);
    let channel_folder_reorder = get(user_reads::get)
        .patch(user_reads::reorder_channel_folders)
        .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
    let profile_field_read = get(user_reads::get);
    let profile_field_write_route = get(user_reads::get)
        .post(user_reads::create_profile_field)
        .patch(user_reads::reorder_profile_fields)
        .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
    let alert_word_route = get(user_reads::get);
    let mut alert_word_write_route = get(user_reads::get).delete(user_reads::remove_alert_words);
    if alert_word_posts {
        alert_word_write_route = alert_word_write_route.post(user_reads::add_alert_words);
    }
    let alert_word_write_route =
        alert_word_write_route.layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
    let mut snippet_route = get(user_reads::get);
    if saved_snippet_writes {
        snippet_route = snippet_route
            .post(user_reads::create_saved_snippet)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
    }
    let navigation_view_post_route = get(user_reads::get)
        .post(user_reads::create_navigation_view)
        .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
    let mut bot_storage_route = get(user_reads::get);
    if bot_storage_deletes {
        bot_storage_route = bot_storage_route.delete(user_reads::delete_bot_storage);
    }
    if bot_storage_updates {
        bot_storage_route = bot_storage_route.put(user_reads::update_bot_storage);
    }
    let bot_storage_route = bot_storage_route.layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
    let draft_read_route = get(user_reads::get);
    let draft_post_route = draft_read_route
        .clone()
        .post(user_reads::create_drafts)
        .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
    let mut scheduled_route = get(user_reads::get);
    if scheduled_writes_enabled {
        scheduled_route = scheduled_route
            .post(user_reads::create_scheduled_message)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
    }
    let mut reminders_route = get(user_reads::get);
    if reminder_writes {
        reminders_route = reminders_route
            .post(user_reads::create_reminder)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
    }
    let mut realm_domains_route = get(user_reads::get);
    if realm_domain_writes {
        realm_domains_route = realm_domains_route
            .post(user_reads::create_realm_domain)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
    }
    let mut linkifiers_route = get(user_reads::get);
    if linkifier_writes {
        linkifiers_route = linkifiers_route
            .patch(user_reads::reorder_realm_linkifiers)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
    }
    let mut routes = Router::new()
        .route(
            user_reads::ALERT_WORDS_PATH,
            if alert_word_writes {
                alert_word_write_route.clone()
            } else {
                alert_word_route.clone()
            },
        )
        .route(saved_snippets::PATH, snippet_route)
        .route(
            drafts::PATH,
            if draft_posts {
                draft_post_route.clone()
            } else {
                draft_read_route.clone()
            },
        )
        .route(attachments::PATH, get(user_reads::get))
        .route(linkifiers::PATH, linkifiers_route.clone())
        .route(realm_domains::PATH, realm_domains_route.clone())
        .route(
            custom_profile_fields::PATH,
            if profile_field_writes {
                profile_field_write_route.clone()
            } else {
                profile_field_read.clone()
            },
        )
        .route(
            navigation_views::PATH,
            if navigation_view_posts {
                navigation_view_post_route.clone()
            } else {
                get(user_reads::get)
            },
        )
        .route(
            channel_folders::PATH,
            if channel_folder_writes {
                channel_folder_reorder.clone()
            } else {
                channel_folder_read.clone()
            },
        )
        .route(bot_storage::PATH, bot_storage_route.clone())
        .route(scheduled_messages::PATH, scheduled_route.clone())
        .route(scheduled_messages::REMINDERS_PATH, reminders_route.clone())
        .route("/health/rust-alert-words", get(user_reads::ready));
    if profile_field_writes {
        let detail = patch(user_reads::write_profile_field_detail)
            .delete(user_reads::write_profile_field_detail)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(profile_field_write::DETAIL_PATH, detail.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(profile_field_write::SESSION_DETAIL_PATH, detail);
        }
    }
    if profile_data_writes {
        let profile_data = patch(user_reads::write_profile_data)
            .delete(user_reads::write_profile_data)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(profile_data_write::PATH, profile_data.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(profile_data_write::SESSION_PATH, profile_data);
        }
    }
    if typing_writes {
        let compose =
            post(user_reads::write_typing).layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        let edit =
            post(user_reads::write_edit_typing).layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes
            .route(typing_write::PATH, compose.clone())
            .route(typing_write::EDIT_PATH, edit.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes
                .route(typing_write::SESSION_PATH, compose)
                .route(typing_write::SESSION_EDIT_PATH, edit);
        }
    }
    if message_interaction_writes {
        let reactions = post(user_reads::write_message_reaction)
            .delete(user_reads::write_message_reaction)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        let submessages =
            post(user_reads::write_submessage).layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes
            .route(message_interaction_write::REACTION_PATH, reactions.clone())
            .route(
                message_interaction_write::SUBMESSAGE_PATH,
                submessages.clone(),
            );
        if browser_enabled && web_writes_enabled {
            routes = routes
                .route(message_interaction_write::SESSION_REACTION_PATH, reactions)
                .route(
                    message_interaction_write::SESSION_SUBMESSAGE_PATH,
                    submessages,
                );
        }
    }
    if default_channels_writes {
        let defaults = post(user_reads::write_default_channels)
            .delete(user_reads::write_default_channels)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        let create = post(user_reads::create_default_channel_group)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        let detail = patch(user_reads::write_default_channel_group)
            .delete(user_reads::write_default_channel_group)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        let members = patch(user_reads::edit_default_channel_group_members)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes
            .route(default_channels_write::PATH, defaults.clone())
            .route(default_channels_write::CREATE_PATH, create.clone())
            .route(default_channels_write::DETAIL_PATH, detail.clone())
            .route(default_channels_write::MEMBERS_PATH, members.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes
                .route(default_channels_write::SESSION_PATH, defaults)
                .route(default_channels_write::SESSION_CREATE_PATH, create)
                .route(default_channels_write::SESSION_DETAIL_PATH, detail)
                .route(default_channels_write::SESSION_MEMBERS_PATH, members);
        }
    }
    if muted_user_writes {
        let mute = post(user_reads::write_muted_user)
            .delete(user_reads::write_muted_user)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(muted_user_write::PATH, mute.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(muted_user_write::SESSION_PATH, mute);
        }
    }
    if realm_emoji_writes {
        let removal = delete(user_reads::deactivate_realm_emoji)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(realm_emoji_write::DETAIL_PATH, removal.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(realm_emoji_write::SESSION_DETAIL_PATH, removal);
        }
    }
    if subscription_writes {
        let bulk = post(user_reads::write_subscriptions)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        let detail = patch(user_reads::write_subscription_detail)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes
            .route(subscription_write::PATH, bulk.clone())
            .route(subscription_write::DETAIL_PATH, detail.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes
                .route(subscription_write::SESSION_PATH, bulk)
                .route(subscription_write::SESSION_DETAIL_PATH, detail);
        }
    }
    if invite_creates {
        let write = post(user_reads::create_email_invite)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(invite_create::PATH, write.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(invite_create::SESSION_PATH, write);
        }
    }
    if multiuse_invite_writes {
        let write = post(user_reads::create_multiuse_invite)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(multiuse_invite_write::PATH, write.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(multiuse_invite_write::SESSION_PATH, write);
        }
    }
    if invitation_writes {
        let email = delete(user_reads::revoke_email_invitation)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        let link = delete(user_reads::revoke_link_invitation)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes
            .route(invitation_write::EMAIL_PATH, email.clone())
            .route(invitation_write::LINK_PATH, link.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes
                .route(invitation_write::EMAIL_SESSION_PATH, email)
                .route(invitation_write::LINK_SESSION_PATH, link);
        }
    }
    if message_flag_writes {
        let flags = post(user_reads::write_message_flags)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        let narrow = post(user_reads::write_message_narrow_flags)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes
            .route(message_flag_write::PATH, flags.clone())
            .route(message_flag_write::NARROW_PATH, narrow.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes
                .route(message_flag_write::SESSION_PATH, flags)
                .route(message_flag_write::SESSION_NARROW_PATH, narrow);
        }
    }
    if message_read_writes {
        let all =
            post(user_reads::mark_all_read).layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        let channel =
            post(user_reads::mark_channel_read).layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        let topic =
            post(user_reads::mark_topic_read).layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes
            .route(message_read_all::PATH, all.clone())
            .route(message_read_write::CHANNEL_PATH, channel.clone())
            .route(message_read_write::TOPIC_PATH, topic.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes
                .route(message_read_all::SESSION_PATH, all)
                .route(message_read_write::CHANNEL_SESSION_PATH, channel)
                .route(message_read_write::TOPIC_SESSION_PATH, topic);
        }
    }
    if group_membership_writes {
        let write = post(user_reads::write_group_membership)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(group_membership_write::PATH, write.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(group_membership_write::SESSION_PATH, write);
        }
    }
    if channel_create_writes {
        let write = post(user_reads::write_channel_create)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(channel_create_write::PATH, write.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(channel_create_write::SESSION_PATH, write);
        }
    }
    if group_create_writes {
        let write = post(user_reads::write_group_create)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(group_create_write::PATH, write.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(group_create_write::SESSION_PATH, write);
        }
    }
    if group_deactivate_writes {
        let write = post(user_reads::write_group_deactivate)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(group_deactivate_write::PATH, write.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(group_deactivate_write::SESSION_PATH, write);
        }
    }
    if group_subgroups_writes {
        let write = post(user_reads::write_group_subgroups)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(group_subgroups_write::PATH, write.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(group_subgroups_write::SESSION_PATH, write);
        }
    }
    if group_metadata_writes {
        let write = patch(user_reads::write_group_metadata)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(group_metadata_write::PATH, write.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(group_metadata_write::SESSION_PATH, write);
        }
    }
    if push_registration_writes {
        let write = post(user_reads::write_push_registration)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(push_registration_write::PATH, write.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(push_registration_write::SESSION_PATH, write);
        }
    }
    if dev_api_key {
        routes = routes.route(
            dev_api_key::PATH,
            post(user_reads::fetch_dev_key).layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT)),
        );
    }
    if password_api_key {
        routes = routes.route(
            password_api_key::PATH,
            post(user_reads::fetch_password_key)
                .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT)),
        );
        if browser_enabled && web_writes_enabled {
            routes = routes.route(
                password_api_key::SESSION_PATH,
                post(user_reads::fetch_session_key)
                    .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT)),
            );
        }
    }
    if api_jwt {
        routes = routes.route(
            api_jwt::PATH,
            post(user_reads::fetch_jwt_key).layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT)),
        );
    }
    if encrypted_push_tests {
        let route = post(user_reads::send_e2ee_test_push)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(push_e2ee_test::PATH, route.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(push_e2ee_test::SESSION_PATH, route);
        }
    }
    if push_tests {
        let route =
            post(user_reads::send_test_push).layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(push_test::PATH, route.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(push_test::SESSION_PATH, route);
        }
    }
    if local_push_token_writes {
        let write = post(user_reads::write_push_token)
            .delete(user_reads::write_push_token)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(push_token_write::ANDROID_PATH, write.clone());
        routes = routes.route(push_token_write::APPLE_PATH, write.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(push_token_write::ANDROID_SESSION_PATH, write.clone());
            routes = routes.route(push_token_write::APPLE_SESSION_PATH, write);
        }
    }
    if api_key_writes {
        let write_own =
            post(user_reads::write_own_api_key).layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        let write_bot =
            post(user_reads::write_bot_api_key).layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(api_key_write::OWN_PATH, write_own);
        routes = routes.route(api_key_write::BOT_PATH, write_bot.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(api_key_write::BOT_SESSION_PATH, write_bot);
        }
    }
    if device_writes {
        let write =
            post(user_reads::write_device).layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(device_write::REGISTER_PATH, write.clone());
        routes = routes.route(device_write::REMOVE_PATH, write.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes
                .route(device_write::REGISTER_WEB_PATH, write.clone())
                .route(device_write::REMOVE_WEB_PATH, write);
        }
    }
    if realm_user_default_writes {
        let write = patch(user_reads::write_realm_user_defaults)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(realm_user_defaults_write::PATH, write.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(realm_user_defaults_write::SESSION_PATH, write);
        }
    }
    if user_settings_writes {
        let command =
            post(user_reads::zcommand).layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route("/api/v1/zcommand", command.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route("/json/zcommand", command);
        }
        let general = patch(user_reads::write_user_settings)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        let display = patch(user_reads::write_web_display_preferences)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        let version = patch(user_reads::write_web_ui_version)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        for path in [
            "/api/v1/settings",
            "/api/v1/settings/display",
            "/api/v1/settings/notifications",
        ] {
            routes = routes.route(path, general.clone());
        }
        routes = routes
            .route("/api/v1/settings/web_display_preferences", display.clone())
            .route("/api/v1/settings/web_ui_version", version.clone());
        if browser_enabled && web_writes_enabled {
            for path in [
                "/json/settings",
                "/json/settings/display",
                "/json/settings/notifications",
            ] {
                routes = routes.route(path, general.clone());
            }
            routes = routes
                .route("/json/settings/web_display_preferences", display)
                .route("/json/settings/web_ui_version", version);
        }
    }
    if message_render_pilot {
        let render = post(user_reads::render_message_preview)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(message_render::PATH, render.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(message_render::SESSION_PATH, render);
        }
    }
    if message_history_read_pilot {
        let history = get(user_reads::get_message_history);
        routes = routes.route(message_history::PATH, history.clone());
        if browser_enabled {
            routes = routes.route(message_history::SESSION_PATH, history);
        }
    }
    if message_sends {
        let send =
            post(user_reads::send_message).layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(message_fetch_read::PATH, send.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(message_fetch_read::SESSION_PATH, send);
        }
    }
    if native_signup {
        routes = user_reads::native_signup::routes(routes);
    }
    if native_events && user_settings_writes {
        let unsubscribe = user_reads::native_email_unsubscribe::unsubscribe;
        routes = routes.route(
            "/accounts/unsubscribe/{category}/{key}",
            get(unsubscribe).post(unsubscribe),
        );
    }
    if native_welcome_mail {
        let unsubscribe = user_reads::native_welcome_email::unsubscribe;
        routes = routes.route(
            user_reads::native_welcome_email::PATH,
            get(unsubscribe).post(unsubscribe),
        );
    }
    if user_creates {
        let create =
            post(user_reads::create_user).layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route("/api/v1/users", create.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route("/json/users", create);
        }
    }
    if message_reports {
        let report =
            post(user_reads::report_message).layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route("/api/v1/messages/{id}/report", report.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route("/json/messages/{id}/report", report);
        }
    }
    if welcome_messages {
        let welcome = post(user_reads::send_welcome_message)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(welcome_message::PATH, welcome.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(welcome_message::SESSION_PATH, welcome);
        }
    }
    if message_fetch_read {
        let fetch = get(user_reads::get_message_page);
        routes = routes.route(message_fetch_read::PATH, fetch.clone());
        if browser_enabled {
            routes = routes.route(message_fetch_read::SESSION_PATH, fetch);
        }
    }
    if message_summary_enabled {
        let summary = get(user_reads::get_message_summary);
        routes = routes.route(message_summary::PATH, summary.clone());
        if browser_enabled {
            routes = routes.route(message_summary::SESSION_PATH, summary);
        }
    }
    if local_billing {
        routes = routes.route(
            self_hosted_billing::PATH,
            get(user_reads::get_self_hosted_billing),
        );
    }
    if local_billing_redirect {
        routes = routes.route(
            self_hosted_billing::REDIRECT_PATH,
            get(user_reads::get_self_hosted_billing_redirect),
        );
    }
    if message_narrow_matches {
        let matches = get(user_reads::get_message_matches);
        routes = routes.route(narrow_matches::PATH, matches.clone());
        if browser_enabled {
            routes = routes.route(narrow_matches::SESSION_PATH, matches);
        }
    }
    if message_content_writes {
        let write = patch(user_reads::write_message_content)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(read_message::PATH, write.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(read_message::SESSION_PATH, write);
        }
    }
    if message_delete_writes {
        let write = delete(user_reads::write_message_delete)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        let topic = post(user_reads::write_topic_delete)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes
            .route(read_message::PATH, write.clone())
            .route(topic_delete_write::PATH, topic.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes
                .route(read_message::SESSION_PATH, write)
                .route(topic_delete_write::SESSION_PATH, topic);
        }
    }
    if message_read_one {
        let read = get(user_reads::get_message);
        routes = routes.route(read_message::PATH, read.clone());
        if browser_enabled {
            routes = routes.route(read_message::SESSION_PATH, read);
        }
    }
    if presence_writes {
        let ping =
            post(user_reads::update_presence).layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(presence_write::PATH, ping.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(presence_write::SESSION_PATH, ping);
        }
    }
    if bot_creates {
        let create =
            post(user_reads::create_bot).layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(bot_reads::PATH, create.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(bot_reads::SESSION_PATH, create);
        }
    }
    if bot_read_pilot {
        let list = get(user_reads::get);
        let key = get(user_reads::get_bot_key);
        routes = routes
            .route(bot_reads::PATH, list.clone())
            .route(bot_reads::KEY_PATH, key.clone());
        if browser_enabled {
            routes = routes
                .route(bot_reads::SESSION_PATH, list)
                .route(bot_reads::SESSION_KEY_PATH, key);
        }
    }
    if channel_folder_writes {
        let create = post(user_reads::create_channel_folder)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        let detail = patch(user_reads::update_channel_folder)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes
            .route(channel_folder_write::CREATE_PATH, create.clone())
            .route(channel_folder_write::DETAIL_PATH, detail.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes
                .route(channel_folder_write::SESSION_CREATE_PATH, create)
                .route(channel_folder_write::SESSION_DETAIL_PATH, detail);
        }
    }
    if emoji_reads {
        routes = routes.route(realm_emoji::PATH, get(user_reads::get));
    }
    if user_group_read_pilot {
        routes = routes
            .route(group_listing_request::PATH, get(user_reads::get))
            .route(group_listing_request::SESSION_PATH, get(user_reads::get));
    }
    if user_group_detail_read_pilot {
        use group_detail_request::DetailKind::{Members, Subgroups};
        let members = get(user_reads::get_group_detail).layer(Extension(Members));
        let subgroups = get(user_reads::get_group_detail).layer(Extension(Subgroups));
        routes = routes
            .route("/api/v1/user_groups/{id}/members", members.clone())
            .route("/json/user_groups/{id}/members", members)
            .route("/api/v1/user_groups/{id}/subgroups", subgroups.clone())
            .route("/json/user_groups/{id}/subgroups", subgroups);
    }
    if user_group_membership_read_pilot {
        let membership = get(user_reads::get_group_membership);
        routes = routes
            .route(
                "/api/v1/user_groups/{id}/members/{user_id}",
                membership.clone(),
            )
            .route("/json/user_groups/{id}/members/{user_id}", membership);
    }
    if channel_email_enabled {
        let email = get(user_reads::get_channel_email);
        routes = routes.route(channel_email::PATH, email.clone());
        if browser_enabled {
            routes = routes.route(channel_email::SESSION_PATH, email);
        }
    }
    if channel_id_read_pilot {
        routes = routes
            .route(channel_id::PATH, get(user_reads::get))
            .route(channel_id::SESSION_PATH, get(user_reads::get));
    }
    if own_subscription_writes {
        let write = post(user_reads::add_own_subscription)
            .delete(user_reads::remove_own_subscription)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(channel_details::OWN_PATH, write.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(channel_details::OWN_SESSION_PATH, write);
        }
    }
    if own_subscriptions {
        let read = get(user_reads::get);
        routes = routes
            .route(channel_details::OWN_PATH, read.clone())
            .route(channel_details::OWN_SESSION_PATH, read);
    }
    if realm_presence_rehearsal {
        let read = get(user_reads::get);
        routes = routes
            .route(realm_presence::PATH, read.clone())
            .route(realm_presence::SESSION_PATH, read);
    }
    if presence_rehearsal {
        let read = get(user_reads::get_single_presence);
        routes = routes
            .route(single_presence::PATH, read.clone())
            .route(single_presence::SESSION_PATH, read);
    }
    if thumbnail_status {
        let read = get(user_reads::get_thumbnail_status);
        routes = routes.route(thumbnail_read::PATH, read.clone());
        if browser_enabled {
            routes = routes.route(thumbnail_read::SESSION_PATH, read);
        }
    }
    if attachment_urls {
        let read = get(user_reads::get_attachment_url);
        routes = routes
            .route(attachment_url::PATH, read.clone())
            .route(attachment_url::SESSION_PATH, read);
    }
    if channel_mutation_writes {
        let details = axum::routing::patch(user_reads::write_channel_mutation)
            .delete(user_reads::write_channel_mutation)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        let delete_icon = axum::routing::delete(user_reads::write_channel_mutation)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes
            .route(channel_details::PATH, details.clone())
            .route("/api/v1/streams/{id}/icon", delete_icon.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes
                .route(channel_details::SESSION_PATH, details)
                .route("/json/streams/{id}/icon", delete_icon);
        }
    }
    if channel_icon_rehearsal {
        let read = get(user_reads::get_channel_icon);
        routes = routes
            .route("/api/v1/streams/{id}/icon", read.clone())
            .route("/json/streams/{id}/icon", read);
    }
    if directory_rehearsal {
        let read = get(user_reads::get);
        routes = routes
            .route("/api/v1/users", read.clone())
            .route("/json/users", read);
    }
    if peer_profile_rehearsal {
        let read = get(user_reads::get_peer_profile);
        routes = routes
            .route("/api/v1/users/{id}", read.clone())
            .route("/json/users/{id}", read);
    }
    if own_profile_rehearsal {
        let read = get(user_reads::get_own_profile);
        routes = routes
            .route("/api/v1/users/me", read.clone())
            .route("/json/users/me", read);
    }
    if user_status_read_pilot || user_status_writes {
        let admin_write = post(user_reads::write_user_status_admin)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        let own_write = post(user_reads::write_own_user_status)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        let read = get(user_reads::get_user_status);
        let combined = get(user_reads::get_user_status)
            .post(user_reads::write_user_status_admin)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        let method = |writes| match (user_status_read_pilot, writes) {
            (true, true) => combined.clone(),
            (true, false) => read.clone(),
            (false, _) => admin_write.clone(),
        };
        routes = routes.route(user_status_read::PATH, method(user_status_writes));
        if user_status_writes {
            routes = routes.route(user_status_write::PATH, own_write.clone());
        }
        let browser_status_write = browser_enabled && web_writes_enabled && user_status_writes;
        if user_status_read_pilot || browser_status_write {
            routes = routes.route(user_status_read::SESSION_PATH, method(browser_status_write));
        }
        if browser_status_write {
            routes = routes.route(user_status_write::SESSION_PATH, own_write);
        }
    }
    if subscription_status_read_pilot {
        let read = get(user_reads::get_subscription_status);
        routes = routes
            .route(subscription_status::PATH, read.clone())
            .route(subscription_status::SESSION_PATH, read);
    }
    if subscribed_channels_read_pilot {
        let read = get(user_reads::get_subscribed_channels);
        routes = routes
            .route(subscribed_channels::PATH, read.clone())
            .route(subscribed_channels::SESSION_PATH, read);
    }
    if channel_members_read_pilot {
        let read = get(user_reads::get_channel_members);
        routes = routes
            .route(channel_members::PATH, read.clone())
            .route(channel_members::SESSION_PATH, read);
    }
    if channel_details_read_pilot {
        let read = get(user_reads::get_channel_details);
        routes = routes
            .route(channel_details::PATH, read.clone())
            .route(channel_details::SESSION_PATH, read);
    }
    if channel_list_read_pilot {
        let read = get(user_reads::get_channel_list);
        routes = routes
            .route(channel_details::LIST_PATH, read.clone())
            .route(channel_details::LIST_SESSION_PATH, read);
    }
    if read_receipts_read_pilot {
        let read = get(user_reads::get_read_receipts);
        routes = routes
            .route(read_receipts::PATH, read.clone())
            .route(read_receipts::SESSION_PATH, read);
    }
    if invitation_reads {
        let read = get(user_reads::get_invitations);
        routes = routes
            .route(invitation_reads::PATH, read.clone())
            .route(invitation_reads::SESSION_PATH, read);
    }
    if export_consents_read_pilot {
        let read = get(user_reads::get_export_consents);
        routes = routes
            .route(export_consents::PATH, read.clone())
            .route(export_consents::SESSION_PATH, read);
    }
    if realm_exports {
        routes = routes
            .route(realm_exports::PATH, get(user_reads::get))
            .route(realm_exports::SESSION_PATH, get(user_reads::get));
    }
    if let Some(limit) = attachment_upload_limit {
        routes = routes
            .route(
                user_reads::native_tus::PATH,
                post(user_reads::native_tus::handle).layer(DefaultBodyLimit::max(64 * 1024)),
            )
            .route(
                user_reads::native_tus::AUTH_PATH,
                get(user_reads::native_tus::authorize),
            );
        let write = post(user_reads::upload_attachment).layer(DefaultBodyLimit::max(limit));
        routes = routes.route(attachment_upload::PATH, write.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(attachment_upload::SESSION_PATH, write);
        }
    }
    if attachment_deletes {
        let write = axum::routing::delete(user_reads::delete_attachment)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(attachment_delete::PATH, write.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(attachment_delete::SESSION_PATH, write);
        }
    }
    if realm_export_deletes {
        let write = axum::routing::delete(user_reads::delete_realm_export)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(realm_export_delete::PATH, write.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(realm_export_delete::SESSION_PATH, write);
        }
    }
    if realm_export_writes {
        let write = post(user_reads::request_realm_export)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(realm_exports::PATH, write.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(realm_exports::SESSION_PATH, write);
        }
    }
    let realm_domain_detail = patch(user_reads::write_realm_domain_detail)
        .delete(user_reads::write_realm_domain_detail)
        .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
    let linkifier_create = post(user_reads::create_realm_linkifier)
        .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
    let linkifier_detail = patch(user_reads::write_realm_linkifier_detail)
        .delete(user_reads::write_realm_linkifier_detail)
        .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
    if linkifier_writes {
        routes = routes
            .route(realm_linkifier_write::PATH, linkifier_create.clone())
            .route(realm_linkifier_write::DETAIL_PATH, linkifier_detail.clone());
    }
    if realm_domain_writes {
        routes = routes.route(realm_domain_write::DETAIL_PATH, realm_domain_detail.clone());
    }
    let playgrounds_create = post(user_reads::create_realm_playground)
        .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
    let playgrounds_delete = delete(user_reads::delete_realm_playground)
        .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
    if realm_playground_writes {
        routes = routes
            .route(realm_playgrounds::PATH, playgrounds_create.clone())
            .route(realm_playgrounds::DETAIL_PATH, playgrounds_delete.clone());
    }
    if user_name_writes {
        let write = axum::routing::patch(user_reads::update_user_name)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(user_name_write::PATH, write.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(user_name_write::SESSION_PATH, write);
        }
    }
    if let Some(body_limit) = realm_emoji_uploads {
        let write = post(user_reads::upload_realm_emoji).layer(DefaultBodyLimit::max(body_limit));
        routes = routes.route(realm_emoji_write::DETAIL_PATH, write.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(realm_emoji_write::SESSION_DETAIL_PATH, write);
        }
    }
    if let Some(body_limit) = channel_icon_uploads {
        let write = post(user_reads::upload_channel_icon).layer(DefaultBodyLimit::max(body_limit));
        routes = routes.route("/api/v1/streams/{id}/icon", write.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route("/json/streams/{id}/icon", write);
        }
    }
    if let Some(body_limit) = avatar_uploads {
        let write =
            axum::routing::post(user_reads::upload_avatar).layer(DefaultBodyLimit::max(body_limit));
        routes = routes.route(avatar_upload::PATH, write.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(avatar_upload::SESSION_PATH, write);
        }
    }
    if avatar_resets {
        let write = axum::routing::delete(user_reads::reset_avatar)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(avatar_reset::PATH, write.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(avatar_reset::SESSION_PATH, write);
        }
    }
    if bot_settings_writes {
        let write = axum::routing::patch(user_reads::update_bot_settings)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(bot_settings_write::PATH, write.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(bot_settings_write::SESSION_PATH, write);
        }
    }
    if onboarding_writes {
        let write = post(user_reads::mark_onboarding_step)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(onboarding_write::PATH, write.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(onboarding_write::SESSION_PATH, write);
        }
    }
    if realm_deactivates {
        let deactivate =
            post(user_reads::deactivate_realm).layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(realm_deactivate::PATH, deactivate.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(realm_deactivate::SESSION_PATH, deactivate);
        }
    }
    if event_register {
        let register =
            post(user_reads::register_events).layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(event_register::PATH, register.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(event_register::SESSION_PATH, register);
        }
    }
    if oauth_video_call_writes {
        let create = post(user_reads::create_oauth_video_call)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        for path in [
            "/api/v1/calls/google_meet/create",
            "/api/v1/calls/webex/create",
            "/api/v1/calls/zoom/create",
        ] {
            routes = routes.route(path, create.clone());
        }
        if browser_enabled && web_writes_enabled {
            for path in [
                "/json/calls/google_meet/create",
                "/json/calls/webex/create",
                "/json/calls/zoom/create",
            ] {
                routes = routes.route(path, create.clone());
            }
        }
    }
    if video_call_writes {
        let nextcloud = post(user_reads::create_nextcloud_call)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        let groups = post(user_reads::create_constructor_groups_call)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes
            .route("/api/v1/calls/nextcloud_talk/create", nextcloud.clone())
            .route("/api/v1/calls/constructorgroups/create", groups.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes
                .route("/json/calls/nextcloud_talk/create", nextcloud)
                .route("/json/calls/constructorgroups/create", groups);
        }
    }
    if bigbluebutton_links {
        let read = get(user_reads::get_bigbluebutton_link);
        routes = routes
            .route(bigbluebutton_link::PATH, read.clone())
            .route(bigbluebutton_link::SESSION_PATH, read);
    }
    if user_deactivations {
        let own = axum::routing::delete(user_reads::deactivate_own_account)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        let user = axum::routing::delete(user_reads::deactivate_user_account)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        let bot = axum::routing::delete(user_reads::deactivate_bot_account)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes
            .route(user_deactivate::OWN_PATH, own.clone())
            .route(user_deactivate::USER_PATH, user.clone())
            .route(user_deactivate::BOT_PATH, bot.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes
                .route(user_deactivate::OWN_SESSION_PATH, own)
                .route(user_deactivate::USER_SESSION_PATH, user)
                .route(user_deactivate::BOT_SESSION_PATH, bot);
        }
    }
    if user_reactivations {
        let write = axum::routing::post(user_reads::reactivate_user)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(user_reactivate::PATH, write.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(user_reactivate::SESSION_PATH, write);
        }
    }
    if invite_resends {
        let write = axum::routing::post(user_reads::resend_invitation)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(invite_resend::PATH, write.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(invite_resend::SESSION_PATH, write);
        }
    }
    if realm_settings_writes {
        let write = axum::routing::patch(user_reads::update_realm_settings)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(realm_settings_write::PATH, write.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes.route(realm_settings_write::SESSION_PATH, write);
        }
    }
    if let Some((icon_limit, logo_limit)) = realm_asset_upload_limits {
        let icon = post(user_reads::upload_realm_asset)
            .layer(DefaultBodyLimit::max(icon_limit + 64 * 1024));
        let logo = post(user_reads::upload_realm_asset)
            .layer(DefaultBodyLimit::max(logo_limit + 64 * 1024));
        routes = routes
            .route(realm_assets::ICON_PATH, icon.clone())
            .route(realm_assets::LOGO_PATH, logo.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes
                .route(realm_assets::ICON_SESSION_PATH, icon)
                .route(realm_assets::LOGO_SESSION_PATH, logo);
        }
    }
    if realm_asset_writes {
        let write = axum::routing::delete(user_reads::delete_realm_asset)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes
            .route(realm_assets::ICON_PATH, write.clone())
            .route(realm_assets::LOGO_PATH, write.clone());
        if browser_enabled && web_writes_enabled {
            routes = routes
                .route(realm_assets::ICON_SESSION_PATH, write.clone())
                .route(realm_assets::LOGO_SESSION_PATH, write);
        }
    }
    if realm_asset_reads {
        let read = get(user_reads::get_realm_asset);
        routes = routes
            .route(realm_assets::ICON_PATH, read.clone())
            .route(realm_assets::ICON_SESSION_PATH, read.clone())
            .route(realm_assets::LOGO_PATH, read.clone())
            .route(realm_assets::LOGO_SESSION_PATH, read);
    }
    if channel_topics {
        let read = get(user_reads::get_channel_topics);
        routes = routes.route(channel_topics::PATH, read.clone());
        if browser_enabled {
            routes = routes.route(channel_topics::SESSION_PATH, read);
        }
    }
    let snippet_detail_route = patch(user_reads::write_saved_snippet_detail)
        .delete(user_reads::write_saved_snippet_detail)
        .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
    if saved_snippet_writes {
        routes = routes.route(saved_snippets::DETAIL_PATH, snippet_detail_route.clone());
    }
    let mut draft_detail_route = axum::routing::MethodRouter::new();
    if draft_deletes {
        draft_detail_route = draft_detail_route.delete(user_reads::delete_draft);
    }
    if draft_patches {
        draft_detail_route = draft_detail_route.patch(user_reads::edit_draft);
    }
    let draft_detail_route = draft_detail_route.layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
    if draft_deletes || draft_patches {
        routes = routes.route(drafts::DETAIL_PATH, draft_detail_route.clone());
    }
    let scheduled_job_delete: axum::routing::MethodRouter<_> =
        delete(user_reads::delete_scheduled_job)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
    let reminder_detail_route = scheduled_job_delete
        .clone()
        .layer(axum::Extension(scheduled_messages::JobKind::Reminder));
    let mut scheduled_message_detail_route = axum::routing::MethodRouter::new();
    if scheduled_message_deletes {
        scheduled_message_detail_route = scheduled_message_detail_route
            .delete(user_reads::delete_scheduled_job)
            .layer(axum::Extension(scheduled_messages::JobKind::Message));
    }
    if scheduled_message_reschedules {
        scheduled_message_detail_route =
            scheduled_message_detail_route.patch(user_reads::edit_scheduled_message);
    }
    let scheduled_message_detail_route =
        scheduled_message_detail_route.layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
    if reminder_deletes {
        routes = routes.route(
            scheduled_messages::REMINDER_DETAIL_PATH,
            reminder_detail_route.clone(),
        );
    }
    if scheduled_message_deletes || scheduled_message_reschedules {
        routes = routes.route(
            scheduled_messages::DETAIL_PATH,
            scheduled_message_detail_route.clone(),
        );
    }
    let navigation_view_detail_route = patch(user_reads::write_navigation_view_detail)
        .delete(user_reads::write_navigation_view_detail)
        .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
    if navigation_view_details {
        routes = routes.route(
            navigation_views::DETAIL_PATH,
            navigation_view_detail_route.clone(),
        );
    }
    let dm_pin_route = post(user_reads::set_dm_pin)
        .options(dm_pin::options)
        .fallback(dm_pin::unsupported_method)
        .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
    if dm_pin_writes {
        routes = routes.route(dm_pin::PATH, dm_pin_route.clone());
    }
    if user_topic_writes {
        let route = post(user_reads::update_user_topic)
            .options(dm_pin::options)
            .fallback(dm_pin::unsupported_method)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        let muted_route = patch(user_reads::update_muted_topic)
            .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
        routes = routes.route(user_topics::PATH, route.clone());
        routes = routes.route(user_topics::MUTED_PATH, muted_route.clone());
        if web_writes_enabled {
            routes = routes
                .route(user_topics::SESSION_PATH, route)
                .route(user_topics::MUTED_SESSION_PATH, muted_route);
        }
    }
    if browser_enabled {
        if web_writes_enabled && linkifier_writes {
            routes = routes
                .route(realm_linkifier_write::SESSION_PATH, linkifier_create)
                .route(realm_linkifier_write::SESSION_DETAIL_PATH, linkifier_detail);
        }
        if web_writes_enabled && realm_playground_writes {
            routes = routes
                .route(realm_playgrounds::SESSION_PATH, playgrounds_create)
                .route(realm_playgrounds::SESSION_DETAIL_PATH, playgrounds_delete);
        }
        if web_writes_enabled && realm_domain_writes {
            routes = routes.route(realm_domain_write::SESSION_DETAIL_PATH, realm_domain_detail);
        }
        if web_writes_enabled && dm_pin_writes {
            routes = routes.route(dm_pin::SESSION_PATH, dm_pin_route);
        }
        routes = routes.route(
            bot_storage::SESSION_PATH,
            if web_writes_enabled {
                bot_storage_route
            } else {
                get(user_reads::get)
            },
        );
        if emoji_reads {
            routes = routes.route(realm_emoji::SESSION_PATH, get(user_reads::get));
        }
        let mut web_snippet_route = get(user_reads::get);
        if web_writes_enabled && saved_snippet_writes {
            web_snippet_route = web_snippet_route
                .post(user_reads::create_saved_snippet)
                .layer(DefaultBodyLimit::max(form::FORM_BODY_LIMIT));
            routes = routes.route(saved_snippets::SESSION_DETAIL_PATH, snippet_detail_route);
        }
        if web_writes_enabled && (draft_deletes || draft_patches) {
            routes = routes.route(drafts::SESSION_DETAIL_PATH, draft_detail_route);
        }
        if web_writes_enabled && reminder_deletes {
            routes = routes.route(
                scheduled_messages::SESSION_REMINDER_DETAIL_PATH,
                reminder_detail_route,
            );
        }
        if web_writes_enabled && (scheduled_message_deletes || scheduled_message_reschedules) {
            routes = routes.route(
                scheduled_messages::SESSION_DETAIL_PATH,
                scheduled_message_detail_route,
            );
        }
        if web_writes_enabled && navigation_view_details {
            routes = routes.route(
                navigation_views::SESSION_DETAIL_PATH,
                navigation_view_detail_route,
            );
        }
        routes = routes
            .route(
                user_reads::ALERT_WORDS_SESSION_PATH,
                if web_writes_enabled && alert_word_writes {
                    alert_word_write_route
                } else {
                    alert_word_route
                },
            )
            .route(
                drafts::SESSION_PATH,
                if web_writes_enabled && draft_posts {
                    draft_post_route
                } else {
                    draft_read_route
                },
            )
            .route(attachments::SESSION_PATH, get(user_reads::get))
            .route(
                linkifiers::SESSION_PATH,
                if web_writes_enabled {
                    linkifiers_route
                } else {
                    get(user_reads::get)
                },
            )
            .route(
                realm_domains::SESSION_PATH,
                if web_writes_enabled {
                    realm_domains_route
                } else {
                    get(user_reads::get)
                },
            )
            .route(
                custom_profile_fields::SESSION_PATH,
                if web_writes_enabled && profile_field_writes {
                    profile_field_write_route
                } else {
                    profile_field_read
                },
            )
            .route(
                navigation_views::SESSION_PATH,
                if web_writes_enabled && navigation_view_posts {
                    navigation_view_post_route
                } else {
                    get(user_reads::get)
                },
            )
            .route(
                channel_folders::SESSION_PATH,
                if web_writes_enabled && channel_folder_writes {
                    channel_folder_reorder
                } else {
                    channel_folder_read
                },
            )
            .route(
                scheduled_messages::SESSION_PATH,
                if web_writes_enabled {
                    scheduled_route
                } else {
                    get(user_reads::get)
                },
            )
            .route(
                scheduled_messages::SESSION_REMINDERS_PATH,
                if web_writes_enabled {
                    reminders_route
                } else {
                    get(user_reads::get)
                },
            )
            .route(saved_snippets::SESSION_PATH, web_snippet_route);
    }
    if native_events {
        use user_reads::native_events;
        routes = routes
            .route("/api/v1/register", post(native_events::register))
            .route(
                "/api/v1/events",
                get(native_events::poll).delete(native_events::delete),
            )
            .route("/internal/rust_event_notice", post(native_events::receive));
        if browser_enabled && web_writes_enabled {
            routes = routes
                .route("/json/register", post(native_events::register))
                .route(
                    "/json/events",
                    get(native_events::poll).delete(native_events::delete),
                );
        }
    }
    Ok(compatibility_router(locales).merge(routes.with_state(user_reads)))
}

fn compatibility_router(locales: locale::Locales) -> Router {
    Router::new()
        .route("/compatibility", get(compatibility::get))
        .route(doc_permalinks::PATH, get(doc_permalinks::redirect))
        .route(remote_sso_start::PATH, get(remote_sso_start::redirect))
        .nest(
            doc_permalinks::LEGACY_PREFIX,
            doc_permalinks::legacy_router(),
        )
        .with_state(locales)
}
