use std::{
    collections::{HashMap, HashSet},
    error::Error,
    fmt::Display,
    io,
    net::SocketAddr,
    num::NonZeroU32,
    path::Path as FsPath,
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

use axum::{
    Extension,
    body::Body,
    extract::{ConnectInfo, Path, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header, uri::Authority},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use tokio_postgres::Client;

use super::avatar_reset;
use super::avatar_upload;
use super::bigbluebutton_link;
use super::bot_settings_write::{self, Change as BotSettingsChange};
use super::invite_resend;
use super::local_images;
use super::realm_asset_upload;
use super::realm_asset_write::{self, Change as RealmAssetChange};
use super::realm_assets::{self, Asset};
use super::realm_emoji_upload;
use super::realm_settings_write::{self, Change as RealmSettingsChange};
use super::self_hosted_billing;
use super::user_create;
use super::user_create_profile::Identity as NewAccount;
use super::user_deactivate::{self, Target as DeactivationTarget};
use super::user_name_write::{self, Change as UserNameChange};
use super::user_reactivate;
use super::user_topics::{self, TopicUpdate};
use super::{
    DraftWriteConfig, PresenceWritePolicy, ScheduledEmoji, ScheduledWriteConfig, UserReadConfig,
    WebPostScheme,
    activity::{ActivityPublisher, client_name},
    alert_words,
    api_key_write::{self, Target as ApiKeyTarget},
    attachment_delete,
    attachment_upload::{self, Input as AttachmentUpload},
    attachment_url, attachments, bot_create, bot_reads, bot_storage,
    channel_create_write::{self, Change as ChannelCreateChange},
    channel_details,
    channel_email::{self, ChannelEmailConfig},
    channel_folder_write::{self, Change as ChannelFolderChange},
    channel_folders,
    channel_icon::{self, Selection as IconSelection},
    channel_id,
    channel_members::{self, Outcome as ChannelMembers},
    channel_mutation_write::{self, Change as ChannelMutationChange},
    channel_topics, custom_profile_fields,
    database::Database,
    default_channels_write::{
        self, Change as DefaultChannelChange, Target as DefaultChannelTarget,
    },
    device_write::{self, Change as DeviceChange},
    dm_pin::{self, Pin},
    draft_writes, drafts,
    emoji_request::InvalidEmoji,
    export_consents,
    form::{Form, FormError},
    group_create_write::{self, Change as GroupCreateChange},
    group_deactivate_write,
    group_detail_request::{self, DetailKind, DetailReadError},
    group_listing_request::{self, ReadError as GroupReadError},
    group_membership_write::{self, Change as GroupMembershipChange},
    group_metadata_write::{self, Change as GroupMetadataChange},
    group_subgroups_write::{self, Change as GroupSubgroupsChange},
    invitation_reads::{self, InvitationRead},
    invitation_write::{self, Kind as InviteKind},
    linkifiers,
    local_storage::LocalStorage,
    locale::Locales,
    message_content_write::{self, Change as MessageContentChange},
    message_delete_write, message_fetch_read,
    message_flag_write::{self, Change as MessageFlagChange},
    message_history,
    message_interaction_write::{self, Change as MessageInteraction, Target as InteractionTarget},
    message_read_all,
    message_read_write::{
        self, ChannelSelection as ChannelReadSelection, Outcome as MarkReadOutcome,
    },
    message_render, message_send, message_summary,
    multiuse_invite_write::{self, Change as MultiuseInviteChange},
    muted_user_write::{self, Change as MutedUserChange},
    narrow_matches, native_website_drafts,
    navigation_views::{self, NavigationViewUpdate, UpdateOutcome},
    own_profile::{self, ProfileReadRehearsal},
    own_subscription_write::{self, Change as OwnSubscriptionChange},
    peer_profile_card::{self, CardSelection},
    presence_write::{self, Update as PresenceUpdate},
    profile_data_write::{self, Change as ProfileDataChange},
    profile_field_write::{self, Change as ProfileFieldChange},
    push_registration_write::{self, Change as PushRegistrationChange},
    push_token_write::{self, Change as PushTokenChange},
    rate_limit::{RateLimit, RateLimiter},
    read_message::{self, Selection as ReadMessageSelection},
    read_receipts::{self, Outcome as ReadReceipts},
    realm_cache::{self, Entries},
    realm_domain_write::{self, Change as RealmDomainChange},
    realm_domains, realm_emoji, realm_emoji_write, realm_export_delete,
    realm_export_write::{self, Change as RealmExportChange},
    realm_exports,
    realm_linkifier_write::{self, Change as RealmLinkifierChange},
    realm_playgrounds::{self, Change as RealmPlaygroundChange},
    realm_user_defaults_write::{self, Change as RealmUserDefaultsChange},
    realm_write::RealmWrite,
    reminder_write::{self, ReminderWrite},
    saved_snippets::{self, SnippetEvent},
    scheduled_messages::{self, JobKind, RescheduleOutcome},
    scheduled_parameters::{self, ParameterError},
    scheduled_permissions::ChannelError,
    scheduled_write::{Preparation, Resolution, ScheduledWrite},
    session::{SessionLookup, Sessions},
    subscribed_channels::{self, Outcome as SubscribedChannels},
    subscription_status::{self, Outcome as SubscriptionStatus},
    subscription_write::{self, Change as SubscriptionChange},
    thumbnail_read,
    topic_delete_write::{self, Topic as TopicDelete},
    typing_write::{self, Outcome as TypingOutcome, Typing},
    unicode_lowercase::UnicodeLowercase,
    user_directory::{self, DirectorySelection, UserIdsError},
    user_settings_write::{
        self, Change as UserSettingsChange, Target as UserSettingsTarget, UserCache,
    },
    user_status_read::{self, ReadOutcome as StatusReadOutcome},
    user_status_write::{self, StatusWrite, Target as StatusTarget},
    visible_target::event_viewers,
};
use super::{
    event_register, invite_create, message_report, oauth_video_call, realm_deactivate,
    video_call_create, welcome_message,
};

use super::{api_jwt, dev_api_key, onboarding_write, password_api_key, push_e2ee_test, push_test};

use crate::draft_input::{self, ParseError};

pub(super) const ALERT_WORDS_PATH: &str = "/api/v1/users/me/alert_words";
pub(super) const ALERT_WORDS_SESSION_PATH: &str = "/json/users/me/alert_words";
const INCOMING_WEBHOOK_BOT: i16 = 2;
const DUPLICATE_NAVIGATION_VIEW: &str = "Navigation view already exists.";
pub(super) const NEVER_CACHE: &str = "max-age=0, no-cache, no-store, must-revalidate, private";

#[derive(Clone, Copy)]
enum Endpoint {
    AlertWords,
    SavedSnippets,
    Drafts,
    Attachments,
    AttachmentUrl,
    AttachmentDelete,
    AttachmentUpload,
    ThumbnailStatus,
    BotStorage,
    Bots,
    BotKey(Option<i32>),
    Linkifiers,
    RealmDomains,
    RealmUserDefaults,
    DeviceWrite,
    ApiKeyWrite(ApiKeyTarget),
    PushTokenWrite,
    PushTest,
    E2eePushTest,
    PushRegistrationWrite,
    GroupMetadataWrite,
    GroupSubgroupsWrite,
    GroupDeactivateWrite,
    GroupCreateWrite,
    ChannelCreateWrite,
    ChannelMutationWrite(bool),
    ChannelIconUpload,
    GroupMembershipWrite,
    RealmPlaygrounds,
    RealmEmoji,
    RealmEmojiUpload,
    CustomProfileFields,
    ProfileData,
    NavigationViews,
    ChannelFolders,
    MessageRender,
    SendMessage,
    WelcomeMessage,
    MessageReport,
    UserCreate,
    BotCreate,
    SessionApiKey,
    MessageContentWrite,
    MessageDeleteWrite,
    TopicDeleteWrite,
    MessageFlags,
    MessageFlagsNarrow,
    MarkChannelRead,
    UserSettings,
    ZCommand,
    ChannelId,
    ChannelEmail(channel_email::Request),
    BigBlueButtonLink,
    VideoCallCreate(video_call_create::Provider),
    OAuthVideoCall(oauth_video_call::Provider),
    EventRegister,
    RealmDeactivate,
    OnboardingWrite,
    ChannelTopics(Option<i64>),
    UserStatus(Option<i32>),
    OwnProfile,
    NumericPeerProfile(Option<i32>),
    EmailPeerProfile,
    UserDirectory,
    ChannelIcon(Option<i64>),
    RealmIcon,
    BotSettingsWrite,
    RealmSettingsWrite,
    RealmAssetWrite,
    RealmAssetUpload,
    UserNameWrite,
    AvatarUpload,
    AvatarReset,
    RealmLogo,
    SinglePresence,
    RealmPresence,
    PresencePing,
    Typing,
    OwnSubscriptions,
    OwnSubscriptionWrite(bool),
    SubscriptionSettings,
    SubscriptionStatus(Option<i32>, Option<i64>),
    SubscribedChannels(Option<i32>),
    ChannelMembers(Option<i64>),
    ChannelDetails(Option<i64>),
    ChannelList,
    ReadReceipts(Option<i64>),
    MessageHistory(Option<i64>, bool),
    ReadMessage(ReadMessageSelection),
    NarrowMatches,
    FetchMessages,
    MessageSummary,
    SelfHostedBilling { redirect: bool },
    ExportConsents,
    RealmExports,
    RealmExportWrite,
    RealmExportDelete,
    InvitationList,
    UserDeactivation(DeactivationTarget),
    UserReactivation,
    InviteResend,
    InviteCreate,
    MultiuseInviteWrite,
    UserGroups,
    UserTopics,
    MutedUsers,
    DefaultChannels,
    MessageInteraction,
    GroupDetail(DetailKind, Option<i64>),
    GroupMembership(Option<i64>, Option<i32>),
    ScheduledMessages,
    Reminders,
}

#[derive(Clone, Copy)]
enum WriteOperation<'a> {
    CreateSnippet,
    CreateDrafts,
    EditDraft(Option<i64>),
    SetDmPin,
    UpdateUserTopic,
    UpdateMutedTopic,
    WriteMutedUser(MutedUserChange),
    WriteDefaultChannels(&'a DefaultChannelChange),
    WriteMessageInteraction(&'a MessageInteraction),
    RealmDomain(&'a RealmDomainChange),
    RealmUserDefaults(&'a RealmUserDefaultsChange),
    WriteBotSettings(&'a BotSettingsChange),
    WriteRealmSettings(&'a RealmSettingsChange),
    WriteRealmAsset(&'a RealmAssetChange),
    WriteUserName(&'a UserNameChange),
    UploadAvatar(&'a avatar_upload::Input),
    ResetAvatar,
    WriteDevice(DeviceChange),
    WriteApiKey(ApiKeyTarget),
    WritePushToken(&'a PushTokenChange),
    TestPush(&'a push_test::Input),
    E2eeTestPush(&'a push_e2ee_test::Input),
    WritePushRegistration(&'a PushRegistrationChange),
    WriteGroupMetadata(&'a GroupMetadataChange),
    WriteGroupSubgroups(&'a GroupSubgroupsChange),
    WriteGroupDeactivate(i64),
    WriteGroupCreate(&'a GroupCreateChange),
    WriteChannelCreate(&'a ChannelCreateChange),
    WriteChannelMutation(&'a ChannelMutationChange),
    WriteRealmExport(&'a RealmExportChange),
    DeleteRealmExport(i64),
    DeleteAttachment(i64),
    UploadAttachment(&'a AttachmentUpload),
    WriteGroupMembership(&'a GroupMembershipChange),
    RealmPlayground(&'a RealmPlaygroundChange),
    RealmLinkifier(&'a RealmLinkifierChange),
    ChannelFolder(&'a ChannelFolderChange),
    ProfileField(&'a ProfileFieldChange),
    ProfileData(&'a ProfileDataChange),
    DeactivateEmoji(&'a str),
    UploadEmoji(&'a realm_emoji_upload::Input),
    RevokeInvitation(InviteKind, i64),
    DeactivateUser(DeactivationTarget),
    ReactivateUser(i32),
    ResendInvite(i64),
    CreateEmailInvite(&'a invite_create::Change),
    CreateMultiuseInvite(&'a MultiuseInviteChange),
    WriteSubscriptions {
        bulk: bool,
        changes: &'a [SubscriptionChange],
    },
    WriteStatus(&'a StatusWrite),
    RenderMessage(&'a message_render::Input),
    SendMessage(&'a message_send::Input),
    SendWelcomeMessage(&'a str),
    MessageReport(&'a message_report::Input),
    UserCreate(&'a NewAccount),
    BotCreate(&'a bot_create::Input),
    SessionApiKey(&'a str),
    CreateVideoCall(video_call_create::Provider, &'a video_call_create::Input),
    OAuthVideoCall(&'a oauth_video_call::Input),
    RegisterEvents(&'a event_register::Input),
    DeactivateRealm(&'a realm_deactivate::Change),
    OnboardingWrite(&'a onboarding_write::Input),
    WriteMessageContent(&'a MessageContentChange),
    WriteMessageDelete(i32),
    WriteTopicDelete(&'a TopicDelete),
    WriteOwnSubscription(&'a OwnSubscriptionChange),
    WriteMessageFlags(&'a MessageFlagChange),
    WriteMessageNarrowFlags(&'a MessageFlagChange, &'a message_fetch_read::FlagSelection),
    MarkChannelRead(&'a ChannelReadSelection),
    MarkAllRead,
    UserSettings(&'a UserSettingsChange),
    ZCommand(&'a user_settings_write::Command),
    UpdatePresence(PresenceUpdate),
    WriteTyping(&'a Typing),
    CreateNavigationView,
    EditNavigationView(&'a str),
    DeleteNavigationView(&'a str),
    EditSnippet(Option<i64>),
    DeleteSnippet(Option<i64>),
    AddAlertWords,
    RemoveAlertWords,
    DeleteDraft(Option<i64>),
    DeleteScheduledJob(JobKind, Option<i64>),
    ScheduleMessage(&'a ScheduledWrite),
    ScheduleReminder(&'a ReminderWrite),
    InvalidSchedule {
        create: bool,
        error: ParameterError,
    },
    RescheduleMessage {
        id: i64,
        timestamp: i64,
    },
    DeleteBotStorage,
    UpdateBotStorage,
}

impl WriteOperation<'_> {
    fn is_post(self) -> bool {
        if let Self::WriteRealmAsset(change) = self {
            return change.is_upload();
        }
        if let Self::WriteOwnSubscription(change) = self {
            return change.is_join();
        }
        if let Self::WritePushToken(change) = self {
            return change.add;
        }
        if let Self::WriteMessageInteraction(change) = self {
            return change.is_post();
        }
        matches!(
            self,
            Self::ScheduleMessage(ScheduledWrite { id: None, .. })
                | Self::ScheduleReminder(_)
                | Self::InvalidSchedule { create: true, .. }
                | Self::CreateSnippet
                | Self::CreateDrafts
                | Self::SetDmPin
                | Self::WriteDefaultChannels(
                    DefaultChannelChange::Default { add: true, .. }
                        | DefaultChannelChange::Create { .. }
                )
                | Self::WriteMutedUser(MutedUserChange { mute: true, .. })
                | Self::UpdateUserTopic
                | Self::RealmDomain(RealmDomainChange::Add(..))
                | Self::RealmPlayground(RealmPlaygroundChange::Add { .. })
                | Self::RealmLinkifier(RealmLinkifierChange::Add(_))
                | Self::ChannelFolder(ChannelFolderChange::Add { .. })
                | Self::ProfileField(ProfileFieldChange::Add(..))
                | Self::WriteStatus(_)
                | Self::RenderMessage(_)
                | Self::SendMessage(_)
                | Self::SendWelcomeMessage(_)
                | Self::MessageReport(_)
                | Self::UserCreate(_)
                | Self::BotCreate(_)
                | Self::SessionApiKey(_)
                | Self::CreateVideoCall(..)
                | Self::OAuthVideoCall(_)
                | Self::RegisterEvents(_)
                | Self::DeactivateRealm(_)
                | Self::OnboardingWrite(_)
                | Self::ZCommand(_)
                | Self::TestPush(_)
                | Self::E2eeTestPush(_)
                | Self::WriteMessageFlags(_)
                | Self::WriteTopicDelete(_)
                | Self::WriteGroupSubgroups(_)
                | Self::WriteGroupDeactivate(_)
                | Self::WriteGroupCreate(_)
                | Self::WriteChannelCreate(_)
                | Self::UploadAttachment(_)
                | Self::WriteRealmExport(_)
                | Self::WritePushRegistration(_)
                | Self::WriteApiKey(_)
                | Self::WriteGroupMembership(_)
                | Self::ReactivateUser(_)
                | Self::ResendInvite(_)
                | Self::CreateEmailInvite(_)
                | Self::WriteChannelMutation(ChannelMutationChange::UploadIcon { .. })
                | Self::UploadEmoji(_)
                | Self::UploadAvatar(_)
                | Self::CreateMultiuseInvite(_)
                | Self::WriteDevice(_)
                | Self::WriteMessageNarrowFlags(..)
                | Self::MarkChannelRead(_)
                | Self::MarkAllRead
                | Self::UpdatePresence(_)
                | Self::WriteTyping(_)
                | Self::WriteSubscriptions { bulk: true, .. }
                | Self::CreateNavigationView
                | Self::AddAlertWords
        )
    }

    fn is_realm_setting(self) -> bool {
        matches!(
            self,
            Self::RealmDomain(_)
                | Self::RealmPlayground(_)
                | Self::RealmLinkifier(_)
                | Self::ChannelFolder(_)
                | Self::ProfileField(_)
        )
    }
}

impl Endpoint {
    fn activity_name(self) -> &'static str {
        match self {
            Self::AlertWords => "list_alert_words",
            Self::SavedSnippets => "get_saved_snippets",
            Self::Drafts => "fetch_drafts",
            Self::Attachments => "list_by_user",
            Self::AttachmentUrl => "serve_file_url_backend",
            Self::AttachmentDelete => "remove",
            Self::AttachmentUpload => "upload_file_backend",
            Self::ThumbnailStatus => "check_thumbnail_status",
            Self::BotStorage => "get_storage",
            Self::Bots => "get_bots_backend",
            Self::BotKey(_) => "get_bot_api_key",
            Self::Linkifiers => "list_linkifiers",
            Self::RealmDomains => "list_realm_domains",
            Self::RealmUserDefaults => "update_realm_user_settings_defaults",
            Self::GroupMetadataWrite => "edit_user_group",
            Self::ApiKeyWrite(target) => target.activity_name(),
            Self::GroupSubgroupsWrite => "update_subgroups_of_user_group",
            Self::GroupDeactivateWrite => "deactivate_user_group",
            Self::GroupCreateWrite => "add_user_group",
            Self::ChannelCreateWrite => "create_channel",
            Self::ChannelIconUpload => "upload_channel_icon",
            Self::ChannelMutationWrite(_) => {
                unreachable!("channel mutation selects its activity name")
            }
            Self::GroupMembershipWrite => "update_user_group_backend",
            Self::DeviceWrite | Self::PushTokenWrite => {
                unreachable!("device writes select the activity name")
            }
            Self::RealmPlaygrounds => unreachable!("playground writes select the activity name"),
            Self::RealmEmojiUpload => "upload_emoji",
            Self::RealmEmoji => "list_emoji",
            Self::CustomProfileFields => "list_realm_custom_profile_fields",
            Self::ProfileData => unreachable!("profile data writes select the activity name"),
            Self::NavigationViews => "get_navigation_views",
            Self::ChannelFolders => "get_channel_folders",
            Self::MessageRender => "render_message_backend",
            Self::SendMessage => "send_message_backend",
            Self::WelcomeMessage => "send_test_welcome_bot_custom_message",
            Self::MessageReport => "report_message_backend",
            Self::UserCreate => "create_user_backend",
            Self::BotCreate => "add_bot_backend",
            Self::SessionApiKey => "json_fetch_api_key",
            Self::MessageContentWrite => "update_message_backend",
            Self::MessageDeleteWrite => "delete_message_backend",
            Self::TopicDeleteWrite => "delete_in_topic",
            Self::OwnSubscriptionWrite(true) => "add_subscriptions_backend",
            Self::OwnSubscriptionWrite(false) => "remove_subscriptions_backend",
            Self::MessageFlags => "update_message_flags",
            Self::MessageFlagsNarrow => "update_message_flags_for_narrow",
            Self::MarkChannelRead => unreachable!("mark-read writes select the activity name"),
            Self::UserSettings => unreachable!("setting writes select the activity name"),
            Self::ZCommand => "zcommand_backend",
            Self::PushRegistrationWrite => "register_push_device",
            Self::ChannelId => "json_get_stream_id",
            Self::BigBlueButtonLink => "get_bigbluebutton_url",
            Self::VideoCallCreate(provider) => provider.activity_name(),
            Self::OAuthVideoCall(provider) => provider.activity_name(),
            Self::EventRegister => "events_register_backend",
            Self::RealmDeactivate => "deactivate_realm",
            Self::OnboardingWrite => "mark_onboarding_step_as_read",
            Self::PushTest => "send_test_push_notification_api",
            Self::E2eePushTest => "send_e2ee_test_push_notification_api",
            Self::ChannelEmail(_) => "get_stream_email_address",
            Self::ChannelTopics(_) => "get_topics_backend",
            Self::UserStatus(_) => "get_status_backend",
            Self::OwnProfile => "get_profile_backend",
            Self::NumericPeerProfile(_) => "get_member_backend",
            Self::EmailPeerProfile => "get_user_by_email",
            Self::UserDirectory => "get_members_backend",
            Self::ChannelIcon(_) => "serve_channel_icon",
            Self::RealmIcon => "get_icon_backend",
            Self::UserNameWrite => unreachable!("user name changes select the activity name"),
            Self::AvatarUpload => "set_avatar_backend",
            Self::AvatarReset => "delete_avatar_backend",
            Self::BotSettingsWrite => "patch_bot_backend",
            Self::RealmSettingsWrite => "update_realm",
            Self::RealmAssetUpload => unreachable!("realm asset uploads select the activity name"),
            Self::RealmAssetWrite => unreachable!("realm asset writes select the activity name"),
            Self::RealmLogo => "get_logo_backend",
            Self::SinglePresence => "get_presence_backend",
            Self::RealmPresence => "get_statuses_for_realm",
            Self::PresencePing => "update_active_status_backend",
            Self::Typing => unreachable!("typing writes select the activity name"),
            Self::OwnSubscriptions => "list_subscriptions_backend",
            Self::SubscriptionSettings => {
                unreachable!("subscription writes select the activity name")
            }
            Self::SubscriptionStatus(..) => "get_subscription_backend",
            Self::SubscribedChannels(_) => "get_subscribed_channels_backend",
            Self::ChannelMembers(_) => "get_subscribers_backend",
            Self::ChannelDetails(_) => "get_stream_backend",
            Self::ChannelList => "get_streams_backend",
            Self::ReadReceipts(_) => "read_receipts",
            Self::MessageHistory(..) => "get_message_edit_history",
            Self::ReadMessage(_) => "json_fetch_raw_message",
            Self::NarrowMatches => "messages_in_narrow_backend",
            Self::FetchMessages => "get_messages_backend",
            Self::MessageSummary => "get_messages_summary",
            Self::SelfHostedBilling { redirect: true } => "self_hosting_auth_redirect_endpoint",
            Self::SelfHostedBilling { redirect: false } => "self_hosting_auth_json_endpoint",
            Self::ExportConsents => "get_users_export_consents",
            Self::RealmExports => "get_realm_exports",
            Self::RealmExportWrite => "export_realm",
            Self::RealmExportDelete => "delete_realm_export",
            Self::InvitationList => "get_user_invites",
            Self::UserDeactivation(target) => target.activity_name(),
            Self::UserReactivation => "reactivate_user_backend",
            Self::InviteResend => "resend_user_invite_email",
            Self::InviteCreate => "invite_users_backend",
            Self::MultiuseInviteWrite => "generate_multiuse_invite_backend",
            Self::UserGroups => "get_user_groups",
            Self::UserTopics => "update_user_topic",
            Self::MutedUsers => unreachable!("mute requests select their activity name"),
            Self::MessageInteraction => {
                unreachable!("message interactions select their activity name")
            }
            Self::DefaultChannels => {
                unreachable!("default channel requests select their activity name")
            }
            Self::GroupDetail(DetailKind::Members, _) => "get_user_group_members",
            Self::GroupDetail(DetailKind::Subgroups, _) => "get_subgroups_of_user_group",
            Self::GroupMembership(..) => "get_is_user_group_member",
            Self::ScheduledMessages => "fetch_scheduled_messages",
            Self::Reminders => "fetch_reminders",
        }
    }

    async fn read(
        self,
        database: &Client,
        user_id: i32,
        realm_id: i32,
        query: Option<&str>,
        target_value: Option<&str>,
        state: &UserReads,
    ) -> Result<String, ApiError> {
        let (field, serialized) = match self {
            Self::AlertWords => (
                "alert_words",
                serde_json::to_string(&alert_words::list(database, user_id).await?),
            ),
            Self::SavedSnippets => (
                "saved_snippets",
                serde_json::to_string(&saved_snippets::list(database, user_id).await?),
            ),
            Self::SelfHostedBilling { redirect } => {
                if !self_hosted_billing::may_manage(database, user_id, realm_id).await? {
                    return Err(ApiError::BadRequest(self_hosted_billing::PERMISSION_ERROR));
                }
                if redirect {
                    return Ok(String::new());
                }
                let form = Form::from_query(query).map_err(ApiError::Form)?;
                let location = serde_json::json!(self_hosted_billing::NOT_CONFIGURED_URL);
                let extra = ignored_parameters(&form, &["client", "next_page"]);
                return Ok(format!("\"billing_access_url\":{location}{extra}"));
            }
            Self::Linkifiers => (
                "linkifiers",
                serde_json::to_string(&linkifiers::list(database, realm_id).await?),
            ),
            Self::RealmDomains => (
                "domains",
                serde_json::to_string(&realm_domains::list(database, realm_id).await?),
            ),
            Self::RealmEmoji => (
                "emoji",
                serde_json::to_string(
                    &realm_emoji::list(
                        database,
                        realm_id,
                        state
                            .emoji_url_base
                            .as_deref()
                            .expect("emoji route configured"),
                    )
                    .await?,
                ),
            ),
            Self::CustomProfileFields => (
                "custom_fields",
                serde_json::to_string(&custom_profile_fields::list(database, realm_id).await?),
            ),
            Self::NavigationViews => (
                "navigation_views",
                serde_json::to_string(&navigation_views::list(database, user_id).await?),
            ),
            Self::UserGroups => {
                let listing =
                    group_listing_request::read_authenticated(database, user_id, realm_id, query)
                        .await
                        .map_err(|err| {
                            group_read_error(err, group_listing_request::INCLUDE_DEACTIVATED)
                        })?;
                let object =
                    serde_json::to_string(&listing).expect("group listing can serialize to JSON");
                // The common read response adds result/msg to these object fields.
                return Ok(object[1..object.len() - 1].to_owned());
            }
            Self::GroupDetail(kind, id) => {
                let listing = group_detail_request::read_authenticated_group_detail(
                    database, user_id, realm_id, id, kind, query,
                )
                .await
                .map_err(|error| group_detail_error(error, kind.direct_parameter()))?;
                let object =
                    serde_json::to_string(&listing).expect("group details can serialize to JSON");
                return Ok(object[1..object.len() - 1].to_owned());
            }
            Self::GroupMembership(group_id, target_user_id) => {
                let membership = group_detail_request::read_authenticated_group_membership(
                    database,
                    user_id,
                    realm_id,
                    group_id,
                    target_user_id,
                    query,
                )
                .await
                .map_err(|error| {
                    group_detail_error(error, group_detail_request::DIRECT_MEMBER_ONLY)
                })?;
                let object = serde_json::to_string(&membership)
                    .expect("group membership can serialize to JSON");
                return Ok(object[1..object.len() - 1].to_owned());
            }
            Self::ChannelId => {
                let form = Form::from_query(query).map_err(ApiError::Form)?;
                let name = form
                    .value(channel_id::STREAM)
                    .ok_or(ApiError::Form(FormError::Missing(channel_id::STREAM)))?;
                let stream_id = channel_id::find(database, user_id, realm_id, name)
                    .await?
                    .ok_or_else(|| ApiError::InvalidChannelName(name.to_owned()))?;
                let extra = ignored_parameters(&form, &[channel_id::STREAM, "client"]);
                return Ok(format!("\"stream_id\":{stream_id}{extra}"));
            }
            Self::ChannelTopics(channel_id) => {
                let form = Form::from_query(query).map_err(ApiError::Form)?;
                let allow_empty = form
                    .json_bool(channel_topics::ALLOW_EMPTY)
                    .map_err(ApiError::Form)?
                    .unwrap_or(false);
                let topics = channel_topics::read(
                    database,
                    user_id,
                    realm_id,
                    channel_id.ok_or(ApiError::InvalidChannelId)?,
                    allow_empty,
                    state
                        .channel_topics_lowercase
                        .as_deref()
                        .expect("topic route configured"),
                )
                .await?
                .ok_or(ApiError::InvalidChannelId)?;
                let topics = serde_json::to_string(&topics).expect("topics can serialize to JSON");
                let extra = ignored_parameters(&form, &[channel_topics::ALLOW_EMPTY, "client"]);
                return Ok(format!("\"topics\":{topics}{extra}"));
            }
            Self::SinglePresence => unreachable!("presence has a decoded path parameter"),
            Self::OwnSubscriptions => {
                let form = Form::from_query(query).map_err(ApiError::Form)?;
                let threshold = state
                    .own_subscription_threshold
                    .expect("own subscriptions configured");
                let roster = match form.value("include_subscribers").unwrap_or("false") {
                    "false" => channel_details::OwnRoster::Omit,
                    "true" => channel_details::OwnRoster::Full,
                    "partial" => channel_details::OwnRoster::Partial {
                        min_channel_size: threshold,
                    },
                    _ => return Err(ApiError::InvalidSubscriberMode),
                };
                let body =
                    channel_details::read_own_subscriptions(database, user_id, realm_id, roster)
                        .await
                        .map_err(ApiError::database_unavailable)?;
                let extra = ignored_parameters(&form, &["include_subscribers", "client"]);
                return Ok(format!("{}{extra}", &body[1..body.len() - 1]));
            }
            Self::RealmPresence => {
                use super::realm_presence::{ReadOutcome, Timing, read};
                let pilot = state
                    .realm_presence_rehearsal
                    .as_ref()
                    .expect("realm presence configured");
                let when = (pilot.clock)()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .map_err(|_| ApiError::DatabaseUnavailable)?;
                let timing = Timing {
                    sampled_at_us: i64::try_from(when.as_micros())
                        .map_err(|_| ApiError::DatabaseUnavailable)?,
                    offset_seconds: pilot.offset_seconds,
                    server_timestamp: when.as_secs_f64(),
                };
                let payload =
                    match read(database, user_id, realm_id, pilot.group_limits, &timing).await? {
                        ReadOutcome::Present(payload) => payload,
                        ReadOutcome::UnknownViewer => return Err(ApiError::MissingAuthentication),
                        ReadOutcome::Unsupported => return Err(ApiError::DatabaseUnavailable),
                    };
                let body =
                    serde_json::to_string(&payload).expect("realm presence serializes to JSON");
                return Ok(body[1..body.len() - 1].to_owned());
            }
            Self::ChannelIcon(_) | Self::RealmIcon | Self::RealmLogo => {
                unreachable!("asset reads return a separate response")
            }
            Self::UserTopics => unreachable!("user topics are a write-only endpoint"),
            Self::AttachmentUrl | Self::ThumbnailStatus => {
                unreachable!("attachment reads return a prepared response")
            }
            Self::RealmPlaygrounds
            | Self::ProfileData
            | Self::RealmUserDefaults
            | Self::UserDeactivation(_)
            | Self::UserReactivation
            | Self::InviteResend
            | Self::InviteCreate
            | Self::MultiuseInviteWrite
            | Self::GroupMetadataWrite
            | Self::ApiKeyWrite(_)
            | Self::GroupSubgroupsWrite
            | Self::GroupDeactivateWrite
            | Self::GroupCreateWrite
            | Self::ChannelCreateWrite
            | Self::ChannelIconUpload
            | Self::ChannelMutationWrite(_)
            | Self::RealmExportWrite
            | Self::RealmExportDelete
            | Self::BotSettingsWrite
            | Self::RealmSettingsWrite
            | Self::RealmAssetUpload
            | Self::RealmAssetWrite
            | Self::UserNameWrite
            | Self::RealmEmojiUpload
            | Self::AvatarUpload
            | Self::AvatarReset
            | Self::AttachmentDelete
            | Self::AttachmentUpload
            | Self::GroupMembershipWrite
            | Self::DeviceWrite
            | Self::PushTokenWrite
            | Self::PushRegistrationWrite
            | Self::SubscriptionSettings
            | Self::BigBlueButtonLink
            | Self::VideoCallCreate(_)
            | Self::OAuthVideoCall(_)
            | Self::EventRegister
            | Self::RealmDeactivate
            | Self::OnboardingWrite
            | Self::PushTest
            | Self::E2eePushTest
            | Self::ChannelEmail(_)
            | Self::MessageRender
            | Self::SendMessage
            | Self::WelcomeMessage
            | Self::MessageReport
            | Self::UserCreate
            | Self::BotCreate
            | Self::SessionApiKey
            | Self::MessageContentWrite
            | Self::MessageDeleteWrite
            | Self::TopicDeleteWrite
            | Self::OwnSubscriptionWrite(_)
            | Self::MessageFlagsNarrow
            | Self::MessageFlags
            | Self::MarkChannelRead
            | Self::UserSettings
            | Self::ZCommand
            | Self::PresencePing
            | Self::Typing
            | Self::MessageInteraction
            | Self::DefaultChannels
            | Self::MutedUsers
            | Self::MessageHistory(..)
            | Self::ReadMessage(_)
            | Self::NarrowMatches
            | Self::FetchMessages
            | Self::MessageSummary
            | Self::Bots
            | Self::BotKey(_) => {
                unreachable!("endpoint prepares its response before accounting")
            }
            Self::UserDirectory => {
                return directory_fields(state, database, Some(user_id), realm_id, query).await;
            }
            Self::NumericPeerProfile(_) | Self::EmailPeerProfile => {
                let form = Form::from_query(query).map_err(ApiError::Form)?;
                let client_gravatar = form
                    .json_bool("client_gravatar")
                    .map_err(ApiError::Form)?
                    .unwrap_or(true);
                let include_fields = form
                    .json_bool("include_custom_profile_fields")
                    .map_err(ApiError::Form)?
                    .unwrap_or(false);
                let profile = match self {
                    Self::NumericPeerProfile(target) => {
                        peer_profile_card::read_numeric_with_runtime_presentation(
                            database,
                            CardSelection {
                                actor: user_id,
                                realm: realm_id,
                                target: target.ok_or(ApiError::MissingTargetUser)?,
                                include_fields,
                                client_gravatar,
                            },
                            state
                                .peer_profile_rehearsal
                                .as_ref()
                                .expect("numeric peer profile configured"),
                        )
                        .await
                    }
                    Self::EmailPeerProfile => {
                        state
                            .peer_email_rehearsal
                            .as_ref()
                            .expect("peer email profile configured")
                            .read(
                                database,
                                CardSelection {
                                    actor: user_id,
                                    realm: realm_id,
                                    target: target_value.expect("decoded peer email"),
                                    include_fields,
                                    client_gravatar,
                                },
                            )
                            .await
                    }
                    _ => unreachable!("peer profile variant"),
                }
                .map_err(|error| match error {
                    peer_profile_card::ReadError::Database(error) => {
                        ApiError::database_unavailable(error)
                    }
                    peer_profile_card::ReadError::InsufficientPermission => {
                        ApiError::RestrictedTargetUser
                    }
                    peer_profile_card::ReadError::AvatarUnavailable
                    | peer_profile_card::ReadError::EmailPolicyUnavailable
                    | peer_profile_card::ReadError::MalformedDirectoryFields(_) => {
                        ApiError::DatabaseUnavailable
                    }
                })?
                .ok_or(ApiError::MissingTargetUser)?;
                let body = serde_json::to_string(&profile).expect("profile serializes to JSON");
                let extra = ignored_parameters(
                    &form,
                    &["client_gravatar", "include_custom_profile_fields", "client"],
                );
                return Ok(format!("\"user\":{body}{extra}"));
            }
            Self::OwnProfile => {
                let profile = state
                    .own_profile_rehearsal
                    .as_ref()
                    .expect("own profile rehearsal configured")
                    .read(database, user_id, realm_id)
                    .await
                    .map_err(|error| match error {
                        own_profile::ReadError::Database(error) => {
                            ApiError::database_unavailable(error)
                        }
                        _ => ApiError::DatabaseUnavailable,
                    })?
                    .ok_or(ApiError::MissingAuthentication)?;
                let body = serde_json::to_string(&profile).expect("profile serializes to JSON");
                return Ok(body[1..body.len() - 1].to_owned());
            }
            Self::UserStatus(target) => {
                let Some(target) = target else {
                    return Err(ApiError::MissingTargetUser);
                };
                match user_status_read::read(database, user_id, realm_id, target).await? {
                    StatusReadOutcome::NotFound => return Err(ApiError::MissingTargetUser),
                    StatusReadOutcome::Deactivated => return Err(ApiError::DeactivatedTargetUser),
                    StatusReadOutcome::Restricted => return Err(ApiError::RestrictedTargetUser),
                    StatusReadOutcome::Visible(status) => {
                        ("status", serde_json::to_string(&status))
                    }
                }
            }
            Self::SubscriptionStatus(target, channel) => {
                let form = Form::from_query(query).map_err(ApiError::Form)?;
                let subscribed =
                    match subscription_status::read(database, user_id, realm_id, target, channel)
                        .await?
                    {
                        SubscriptionStatus::NoSuchUser => return Err(ApiError::MissingTargetUser),
                        SubscriptionStatus::DeactivatedUser => {
                            return Err(ApiError::DeactivatedTargetUser);
                        }
                        SubscriptionStatus::RestrictedUser => {
                            return Err(ApiError::RestrictedTargetUser);
                        }
                        SubscriptionStatus::InvalidChannel => {
                            return Err(ApiError::InvalidChannelId);
                        }
                        SubscriptionStatus::Subscribed(subscribed) => subscribed,
                    };
                // The two IDs are path-only; matching query names are still unsupported.
                let extra = ignored_parameters(&form, &["client"]);
                return Ok(format!("\"is_subscribed\":{subscribed}{extra}"));
            }
            Self::SubscribedChannels(target) => {
                let form = Form::from_query(query).map_err(ApiError::Form)?;
                let target = target.ok_or(ApiError::MissingTargetUser)?;
                let ids =
                    match subscribed_channels::read(database, user_id, realm_id, target).await? {
                        SubscribedChannels::NoSuchUser => return Err(ApiError::MissingTargetUser),
                        SubscribedChannels::DeactivatedUser => {
                            return Err(ApiError::DeactivatedTargetUser);
                        }
                        SubscribedChannels::RestrictedUser => {
                            return Err(ApiError::RestrictedTargetUser);
                        }
                        SubscribedChannels::Visible(ids) => ids,
                    };
                let ids = serde_json::to_string(&ids).expect("channel IDs can serialize to JSON");
                let extra = ignored_parameters(&form, &["client"]);
                return Ok(format!("\"subscribed_channel_ids\":{ids}{extra}"));
            }
            Self::ChannelMembers(channel) => {
                let form = Form::from_query(query).map_err(ApiError::Form)?;
                let channel = channel.ok_or(ApiError::InvalidChannelId)?;
                let roster =
                    match channel_members::read(database, user_id, realm_id, channel).await? {
                        ChannelMembers::InvalidChannel => return Err(ApiError::InvalidChannelId),
                        ChannelMembers::PublicUnavailable => {
                            return Err(ApiError::PublicSubscribersUnavailable);
                        }
                        ChannelMembers::PrivateUnavailable => {
                            return Err(ApiError::PrivateSubscribersUnavailable);
                        }
                        ChannelMembers::Visible(roster) => roster,
                    };
                let roster =
                    serde_json::to_string(&roster).expect("user IDs can serialize to JSON");
                let extra = ignored_parameters(&form, &["client"]);
                return Ok(format!("\"subscribers\":{roster}{extra}"));
            }
            Self::ChannelList => {
                let form = Form::from_query(query).map_err(ApiError::Form)?;
                let options = channel_details::ListOptions::parse(&form).map_err(ApiError::Form)?;
                let streams = channel_details::list(database, user_id, realm_id, options)
                    .await
                    .map_err(ApiError::database_unavailable)?;
                let streams = match streams {
                    channel_details::ListOutcome::Listed(streams) => streams,
                    channel_details::ListOutcome::MissingBotOwner => {
                        return Err(ApiError::ChannelListMissingBotOwner);
                    }
                };
                let extra = ignored_parameters(&form, channel_details::LIST_PARAMETERS);
                return Ok(format!("\"streams\":{streams}{extra}"));
            }
            Self::ChannelDetails(channel) => {
                let form = Form::from_query(query).map_err(ApiError::Form)?;
                let channel = channel.ok_or(ApiError::InvalidChannelId)?;
                let stream = channel_details::read(database, user_id, realm_id, channel)
                    .await
                    .map_err(ApiError::database_unavailable)?
                    .ok_or(ApiError::InvalidChannelId)?;
                let extra = ignored_parameters(&form, &["client"]);
                return Ok(format!("\"stream\":{stream}{extra}"));
            }
            Self::InvitationList => {
                let policy = state
                    .invitation_policy
                    .as_ref()
                    .expect("invitation route configured");
                let entries =
                    invitation_reads::read_with_origin(database, user_id, realm_id, |realm| {
                        if realm.is_empty() && state.native_invitations() {
                            policy.root_domain_uri.clone()
                        } else {
                            policy.realm_url(realm)
                        }
                    })
                    .await
                    .map_err(ApiError::database_unavailable)?;
                match entries {
                    InvitationRead::Allowed(entries) => {
                        ("invites", serde_json::to_string(&entries))
                    }
                    InvitationRead::Guest => return Err(ApiError::UserGroupGuest),
                    InvitationRead::Bot => return Err(ApiError::InvitationBot),
                    InvitationRead::MissingActor => return Err(ApiError::DeactivatedUser),
                }
            }
            Self::ExportConsents => {
                // Django's untyped endpoint ignores extra query parameters.
                let consents = export_consents::read(database, user_id, realm_id)
                    .await?
                    .ok_or(ApiError::AdministratorRequired)?;
                ("export_consents", serde_json::to_string(&consents))
            }
            Self::RealmExports => unreachable!("realm exports are read before accounting"),
            Self::ReadReceipts(id) => {
                let form = Form::from_query(query).map_err(ApiError::Form)?;
                let id = id.ok_or(ApiError::InvalidMessage)?;
                let users = match read_receipts::read(database, user_id, realm_id, id).await? {
                    ReadReceipts::NoMessage => return Err(ApiError::InvalidMessage),
                    ReadReceipts::Disabled => return Err(ApiError::ReadReceiptsDisabled),
                    ReadReceipts::Visible(users) => users,
                };
                let users = serde_json::to_string(&users).expect("user IDs can serialize to JSON");
                let extra = ignored_parameters(&form, &["client"]);
                return Ok(format!("\"user_ids\":{users}{extra}"));
            }
            Self::ChannelFolders => {
                let form = Form::from_query(query).map_err(ApiError::Form)?;
                let folders = channel_folders::list(
                    database,
                    realm_id,
                    channel_folders::include_archived(&form).map_err(ApiError::Form)?,
                )
                .await?;
                let folders =
                    serde_json::to_string(&folders).expect("database fields can serialize to JSON");
                let extra =
                    ignored_parameters(&form, &[channel_folders::INCLUDE_ARCHIVED, "client"]);
                return Ok(format!("\"channel_folders\":{folders}{extra}"));
            }
            Self::BotStorage => {
                let form = Form::from_query(query).map_err(ApiError::Form)?;
                let storage = bot_storage::read(
                    database,
                    user_id,
                    bot_storage::keys(&form).map_err(ApiError::Form)?,
                )
                .await?
                .ok_or(ApiError::BotStorageKeyNotFound)?;
                let storage =
                    serde_json::to_string(&storage).expect("database fields can serialize to JSON");
                let extra = ignored_parameters(&form, &[bot_storage::KEYS, "client"]);
                return Ok(format!("\"storage\":{storage}{extra}"));
            }
            Self::ScheduledMessages | Self::Reminders => {
                let (field, kind) = match self {
                    Self::ScheduledMessages => ("scheduled_messages", JobKind::Message),
                    _ => ("reminders", JobKind::Reminder),
                };
                let form = Form::from_query(query).map_err(ApiError::Form)?;
                let entries = scheduled_messages::list(database, user_id, realm_id, kind).await?;
                let entries =
                    serde_json::to_string(&entries).expect("database fields can serialize to JSON");
                let extra = ignored_parameters(&form, &["client"]);
                return Ok(format!("\"{field}\":{entries}{extra}"));
            }
            Self::Drafts => {
                require_draft_synchronization(database, user_id).await?;
                let drafts = drafts::list(database, user_id).await?;
                let list =
                    serde_json::to_string(&drafts).expect("database fields can serialize to JSON");
                return Ok(format!("\"count\":{},\"drafts\":{list}", drafts.len()));
            }
            Self::Attachments => {
                let (attachments, upload_space_used) =
                    attachments::list(database, user_id, realm_id).await?;
                let list = serde_json::to_string(&attachments)
                    .expect("database fields can serialize to JSON");
                return Ok(format!(
                    "\"attachments\":{list},\"upload_space_used\":{upload_space_used}"
                ));
            }
        };
        let value = serialized.expect("database fields can serialize to JSON");
        Ok(format!("\"{field}\":{value}"))
    }
}

async fn require_draft_synchronization(database: &Client, user_id: i32) -> Result<(), ApiError> {
    if drafts::synchronization_enabled(database, user_id).await? {
        Ok(())
    } else {
        Err(ApiError::DraftSyncDisabled)
    }
}

pub(super) async fn ready(State(state): State<UserReads>) -> Response {
    let ready = state.sessions.is_some()
        && tokio::time::timeout(Duration::from_secs(2), async {
            let Ok(database) = state.database.client().await else {
                return false;
            };
            if database
                .batch_execute(
                    "SELECT u.id, r.id, w.word, s.session_key
                 FROM zulip.zerver_userprofile u, zulip.zerver_realm r,
                      zulip.zerver_alertword w, zulip.django_session s LIMIT 0",
                )
                .await
                .is_err()
            {
                return false;
            }
            if let Some(limiter) = &state.rate_limiter
                && !limiter.ping().await
            {
                return false;
            }
            if let Some(path) = state.alert_word_cache_manifest
                && !realm_cache::ready(path, Entries::AlertWords).await
            {
                return false;
            }
            if let Some(activity) = &state.activity {
                return activity.ready().await;
            }
            true
        })
        .await
        .unwrap_or(false);
    let (status, body) = if ready {
        (StatusCode::OK, "{\"ready\":true}\n")
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, "{\"ready\":false}\n")
    };
    (
        status,
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        body,
    )
        .into_response()
}

mod additional_registration_state;
mod browser_registration_state;
pub(super) mod native_email_unsubscribe;
pub(super) mod native_events;
mod native_password_change;
pub(super) mod native_signup;
pub(super) mod native_tus;
pub(super) mod native_welcome_email;
mod realm_metadata_snapshot;
mod realm_registration_snapshot;
mod settings_snapshot;
mod user_directory_snapshot;

#[derive(Clone)]
pub(super) struct UserReads {
    database: Arc<Database>,
    external_host: Arc<str>,
    channel_email: Option<ChannelEmailConfig>,
    message_summary: Option<Arc<message_summary::Policy>>,
    emoji_url_base: Option<Arc<str>>,
    user_status_emoji: Option<Arc<ScheduledEmoji>>,
    presence_writes: Option<PresenceWritePolicy>,
    typing_channel_limit: Option<u32>,
    message_read_mobile_shards: Option<NonZeroU32>,
    message_delete_mobile_shards: Option<NonZeroU32>,
    push_registration_mobile_shards: Option<NonZeroU32>,
    locales: Locales,
    rate_limiter: Option<RateLimiter>,
    activity: Option<ActivityPublisher>,
    native_events: Option<native_events::NativeEvents>,
    alert_word_cache_manifest: Option<Arc<FsPath>>,
    linkifier_cache_manifest: Option<Arc<FsPath>>,
    realm_emoji_upload: Option<Arc<local_images::Config>>,
    realm_emoji_cache_manifest: Option<Arc<FsPath>>,
    user_settings_cache_manifest: Option<Arc<FsPath>>,
    default_language_choices: Option<Arc<HashSet<String>>>,
    api_key_cache_manifest: Option<Arc<api_key_write::CacheManifest>>,
    muted_user_cache_manifest: Option<Arc<FsPath>>,
    message_interaction_cache_manifest: Option<Arc<FsPath>>,
    alert_word_lowercase: Option<Arc<UnicodeLowercase>>,
    channel_topics_lowercase: Option<Arc<UnicodeLowercase>>,
    sessions: Option<Arc<Sessions>>,
    own_profile_rehearsal: Option<Arc<ProfileReadRehearsal>>,
    peer_profile_rehearsal: Option<Arc<ProfileReadRehearsal>>,
    peer_email_rehearsal: Option<Arc<peer_profile_card::EmailRehearsal>>,
    directory_rehearsal: Option<Arc<user_directory::Rehearsal>>,
    channel_icon_rehearsal: Option<Arc<channel_icon::Rehearsal>>,
    realm_asset_policy: Option<Arc<realm_assets::Policy>>,
    user_deactivation_cache: Option<Arc<api_key_write::CacheManifest>>,
    user_deactivation_session_cache_prefix: Option<String>,
    user_reactivation_cache: Option<Arc<api_key_write::CacheManifest>>,
    bot_settings_cache: Option<Arc<api_key_write::CacheManifest>>,
    realm_settings_cache: Option<Arc<api_key_write::CacheManifest>>,
    realm_asset_upload: Option<Arc<realm_asset_upload::Config>>,
    realm_asset_cache: Option<Arc<api_key_write::CacheManifest>>,
    user_name_cache: Option<Arc<api_key_write::CacheManifest>>,
    avatar_upload: Option<Arc<local_images::Config>>,
    channel_icon_upload: Option<Arc<local_images::Config>>,
    avatar_upload_cache: Option<Arc<api_key_write::CacheManifest>>,
    avatar_reset_cache: Option<Arc<api_key_write::CacheManifest>>,
    generated_avatars: Option<Arc<super::generated_avatar::GeneratedAvatars>>,
    avatar_changes_disabled: bool,
    presence_rehearsal: Option<Arc<super::single_presence::PresenceRehearsal>>,
    realm_presence_rehearsal: Option<Arc<super::realm_presence::Rehearsal>>,
    own_subscription_threshold: Option<i64>,
    own_subscription_write_limit: Option<usize>,
    invite_resend_policy: Option<Arc<invite_resend::Policy>>,
    video_call_policy: Option<Arc<video_call_create::Policy>>,
    oauth_video_call_policy: Option<Arc<oauth_video_call::Policy>>,
    event_register_policy: Option<Arc<event_register::Policy>>,
    realm_deactivate_policy: Option<Arc<realm_deactivate::Policy>>,
    onboarding_write_policy: Option<Arc<onboarding_write::Policy>>,
    push_test_policy: Option<Arc<push_test::Policy>>,
    push_e2ee_test_policy: Option<Arc<push_e2ee_test::Policy>>,
    api_jwt_policy: Option<Arc<api_jwt::Policy>>,
    password_api_key_policy: Option<Arc<password_api_key::Policy>>,
    ldap_directory: Option<Arc<super::browser_ldap::Directory>>,
    external_signup: Arc<[super::browser_external_auth::OidcSignupPolicy]>,
    dev_api_key_policy: Option<Arc<dev_api_key::Policy>>,
    user_create_policy: Option<Arc<user_create::Policy>>,
    bot_create_policy: Option<Arc<bot_create::Policy>>,
    invitation_policy: Option<Arc<super::public_settings::BrandingPolicy>>,
    multiuse_invite_default_minutes: Option<i32>,
    local_export_origins: Arc<HashMap<i32, String>>,
    realm_export_queue: Option<&'static str>,
    local_export_storage: Option<Arc<LocalStorage>>,
    attachment_storage: Option<Arc<attachment_delete::Storage>>,
    attachment_upload: Option<Arc<attachment_upload::Config>>,
    thumbnail_readiness: Option<Arc<crate::thumbnail_status::ThumbnailReadinessConfig>>,
    web_post_scheme: Option<WebPostScheme>,
    saved_snippet_max_content_length: Option<usize>,
    bot_storage_size_limit: Option<u64>,
    draft_writes: Option<Arc<DraftWriteConfig>>,
    scheduled_writes: Option<ScheduledWriteConfig>,
}

impl UserReads {
    fn native_invitations(&self) -> bool {
        self.invite_resend_policy
            .as_ref()
            .is_some_and(|policy| policy.uses_native_mail())
    }

    pub(super) async fn connect(
        settings: UserReadConfig<'_>,
        locales: Locales,
        external_signup: Vec<super::browser_external_auth::OidcSignupPolicy>,
    ) -> Result<Self, Box<dyn Error>> {
        let native_events = settings
            .native_events_secret
            .map(|path| native_events::NativeEvents::load(path, settings.native_missed_email))
            .transpose()?;
        if settings.native_missed_email && native_events.is_none() {
            return Err("Native missed-message email requires native event delivery".into());
        }
        if native_events.is_some()
            && (settings.activity.is_none()
                || (settings.own_profile_rehearsal.is_none()
                    && settings.peer_profile_rehearsal.is_none()))
        {
            return Err("Native message events require RabbitMQ and message profile assets".into());
        }
        let sessions = settings
            .session
            .map(Sessions::new)
            .transpose()?
            .map(Arc::new);
        if settings.dev_api_key_policy.is_some() && sessions.is_none() {
            return Err("Development API-key exchange requires Django sessions".into());
        }
        if !settings.external_host.split('.').all(valid_label) {
            return Err("ZULIP_RUST_EXTERNAL_HOST must be a hostname without a port".into());
        }
        if settings
            .emoji_url_base
            .is_some_and(|base| !base.ends_with('/') || base.contains(['?', '#']))
        {
            return Err("ZULIP_RUST_EMOJI_URL_BASE must be a URL prefix ending in /".into());
        }
        if settings.realm_emoji_cache_manifest.is_some() && settings.emoji_url_base.is_none() {
            return Err("Realm emoji writes require ZULIP_RUST_EMOJI_URL_BASE".into());
        }
        if let Some(config) = &settings.scheduled_writes {
            config.validate()?;
        }
        if settings.invite_resend_policy.is_some() && settings.invitation_policy.is_none() {
            return Err("Invitation resends require ZULIP_RUST_INVITATION_READ_POLICY".into());
        }
        if settings.multiuse_invite_default_minutes.is_some()
            && settings.invitation_policy.is_none()
        {
            return Err(
                "Multiuse invitation writes require ZULIP_RUST_INVITATION_READ_POLICY".into(),
            );
        }
        if settings.message_content_writes
            && !settings.scheduled_writes.as_ref().is_some_and(|config| {
                config
                    .send_cache
                    .as_ref()
                    .is_some_and(|cache| cache.offline_threshold_secs.is_some())
            })
        {
            return Err("Message content writes require ZULIP_RUST_MESSAGE_SEND_CACHE with the offline threshold".into());
        }
        if let Some(config) = &settings.channel_email {
            config.validate()?;
        }
        if let Some(policy) = &settings.presence_writes {
            policy.validate()?;
        }
        let alert_word_lowercase = settings
            .alert_word_lowercase_file
            .map(UnicodeLowercase::load)
            .transpose()?
            .map(Arc::new);
        if alert_word_lowercase.is_some() && settings.alert_word_cache_manifest.is_none() {
            return Err("Alert-word DELETE requires ZULIP_RUST_ALERT_WORD_CACHE_MANIFEST".into());
        }
        let send_alert_lowercase = alert_word_lowercase.clone();
        let channel_topics_lowercase = settings
            .channel_topics_lowercase_file
            .map(UnicodeLowercase::load)
            .transpose()?
            .map(Arc::new);
        let read_only = settings.activity.is_none()
            && settings.ldap_policy.is_none()
            && !settings.bot_storage_deletes
            && settings.bot_storage_size_limit.is_none()
            && settings.message_summary.is_none();
        let database = Database::connect(settings.database, read_only).await?;
        let rate_limiter = match settings.rate_limit {
            Some(config) => Some(RateLimiter::connect(config).await?),
            None => None,
        };
        if settings.password_api_key_policy.is_some() && rate_limiter.is_none() {
            return Err("Password API-key exchange requires ZULIP_RUST_REDIS_URL".into());
        }
        let saved_snippet_writes = settings.saved_snippet_max_content_length.is_some();
        let activity = match settings.activity {
            Some(config) => Some(
                ActivityPublisher::connect(
                    config,
                    saved_snippet_writes
                        || settings.draft_deletes
                        || settings.draft_writes.is_some()
                        || settings.dm_pin_writes
                        || settings.user_topic_writes
                        || settings.realm_domain_writes
                        || settings.realm_playground_writes
                        || settings.channel_folder_writes
                        || settings.profile_field_writes
                        || settings.profile_data_writes
                        || settings.linkifier_cache_manifest.is_some()
                        || settings.realm_emoji_cache_manifest.is_some()
                        || settings.user_settings_cache_manifest.is_some()
                        || settings.api_key_cache_manifest.is_some()
                        || settings.default_channels_writes
                        || settings.realm_user_default_writes
                        || settings.device_writes
                        || settings.local_push_token_writes
                        || settings.push_registration_mobile_shards.is_some()
                        || settings.group_metadata_writes
                        || settings.group_subgroups_writes
                        || settings.group_deactivate_writes
                        || settings.group_create_writes
                        || settings.channel_create_writes
                        || settings.channel_mutation_writes
                        || settings.realm_export_queue.is_some()
                        || settings.local_export_delete_root.is_some()
                        || settings.user_deactivation_cache_manifest.is_some()
                        || settings.user_reactivation_cache_manifest.is_some()
                        || settings.bot_settings_cache_manifest.is_some()
                        || settings.realm_settings_cache_manifest.is_some()
                        || settings.realm_asset_cache_manifest.is_some()
                        || settings.user_name_cache_manifest.is_some()
                        || settings.channel_icon_upload.is_some()
                        || settings.avatar_upload.is_some()
                        || settings.avatar_reset_cache_manifest.is_some()
                        || settings.attachment_delete_config.is_some()
                        || settings.attachment_upload.is_some()
                        || settings.bot_create_policy.is_some()
                        || settings.group_membership_writes
                        || settings.message_interaction_cache_manifest.is_some()
                        || settings.user_status_writes
                        || settings.presence_writes.is_some()
                        || settings.typing_channel_limit.is_some()
                        || settings.subscription_writes
                        || settings.own_subscription_write_limit.is_some()
                        || settings.invitation_writes
                        || settings.multiuse_invite_default_minutes.is_some()
                        || settings.message_flag_writes
                        || settings.message_read_mobile_shards.is_some()
                        || settings.message_delete_mobile_shards.is_some()
                        || settings.reminder_deletes
                        || settings.scheduled_message_deletes
                        || settings.scheduled_message_reschedules
                        || settings
                            .scheduled_writes
                            .as_ref()
                            .is_some_and(|s| s.message_writes || s.send_cache.is_some())
                        || settings.navigation_view_posts
                        || settings.navigation_view_details
                        || alert_word_lowercase.is_some(),
                    settings.attachment_upload.is_some()
                        || settings
                            .scheduled_writes
                            .as_ref()
                            .is_some_and(|s| s.inline_image_preview.is_some()),
                    settings.presence_writes.is_some(),
                    settings.message_read_mobile_shards,
                    settings.realm_export_queue,
                    (
                        settings.invite_resend_policy.is_some(),
                        settings.user_create_policy.is_some(),
                    ),
                )
                .await?,
            ),
            None if alert_word_lowercase.is_some() => {
                return Err("Alert-word DELETE requires ZULIP_RUST_AMQP_URL".into());
            }
            None if saved_snippet_writes => {
                return Err("Saved snippet writes require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.draft_writes.is_some() => {
                return Err("Draft POST and PATCH require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.dm_pin_writes => {
                return Err("Direct-message pin writes require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.user_topic_writes => {
                return Err("User-topic writes require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.realm_domain_writes => {
                return Err("Realm domain writes require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.realm_playground_writes => {
                return Err("Realm playground writes require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.channel_folder_writes => {
                return Err("Channel folder writes require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.profile_field_writes => {
                return Err("Profile field writes require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.profile_data_writes => {
                return Err("Profile data writes require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.linkifier_cache_manifest.is_some() => {
                return Err("Realm linkifier writes require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.realm_emoji_cache_manifest.is_some() => {
                return Err("Realm emoji writes require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.message_interaction_cache_manifest.is_some() => {
                return Err("Reaction and submessage writes require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.group_membership_writes => {
                return Err("User group membership writes require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.realm_export_queue.is_some()
                || settings.local_export_delete_root.is_some() =>
            {
                return Err("Realm export writes require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.attachment_delete_config.is_some()
                || settings.attachment_upload.is_some() =>
            {
                return Err("Attachment writes require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.avatar_upload.is_some() => {
                return Err("Avatar uploads require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.user_name_cache_manifest.is_some()
                || settings.avatar_reset_cache_manifest.is_some() =>
            {
                return Err("User profile writes require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.user_deactivation_cache_manifest.is_some() => {
                return Err("User deactivation requires ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.user_reactivation_cache_manifest.is_some() => {
                return Err("User reactivation requires ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.bot_settings_cache_manifest.is_some() => {
                return Err("Bot settings writes require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.user_create_policy.is_some() => {
                return Err("Account creation requires ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.bot_create_policy.is_some() => {
                return Err("Bot creation requires ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.dev_api_key_policy.is_some() => {
                return Err("Development API-key exchange requires ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.password_api_key_policy.is_some() => {
                return Err("Password API-key exchange requires ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.api_jwt_policy.is_some() => {
                return Err("JWT API-key exchange requires ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.push_test_policy.is_some() => {
                return Err("Push test notifications require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.onboarding_write_policy.is_some() => {
                return Err("Onboarding writes require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.event_register_policy.is_some() => {
                return Err("Event registration requires ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.video_call_policy.is_some()
                || settings.oauth_video_call_policy.is_some() =>
            {
                return Err("Video call creation requires ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.invite_resend_policy.is_some() => {
                return Err("Invitation resends require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.realm_settings_cache_manifest.is_some() => {
                return Err("Realm settings writes require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.realm_asset_cache_manifest.is_some() => {
                return Err("Realm asset writes require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.channel_create_writes
                || settings.channel_mutation_writes
                || settings.channel_icon_upload.is_some() =>
            {
                return Err("Channel writes require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.group_create_writes => {
                return Err("User group creation requires ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.group_deactivate_writes => {
                return Err("User group deactivation requires ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.group_subgroups_writes => {
                return Err("Group subgroup updates require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.group_metadata_writes => {
                return Err("User group metadata writes require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.push_registration_mobile_shards.is_some() => {
                return Err("Push registration writes require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.local_push_token_writes => {
                return Err("Push token writes require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.device_writes => {
                return Err("Device writes require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.realm_user_default_writes => {
                return Err("Realm user defaults require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.default_channels_writes => {
                return Err("Default channel writes require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.api_key_cache_manifest.is_some() => {
                return Err("API key rotation requires ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.user_settings_cache_manifest.is_some() => {
                return Err("User settings writes require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.user_status_writes => {
                return Err("User status writes require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.presence_writes.is_some() => {
                return Err("Presence writes require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.typing_channel_limit.is_some() => {
                return Err("Typing writes require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.own_subscription_write_limit.is_some() => {
                return Err("Own subscription writes require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.subscription_writes => {
                return Err("Subscription setting writes require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.multiuse_invite_default_minutes.is_some() => {
                return Err("Multiuse invitation writes require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.invitation_writes => {
                return Err("Invitation writes require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.message_flag_writes => {
                return Err("Message flag writes require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.message_delete_mobile_shards.is_some() => {
                return Err("Message deletion requires ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.message_read_mobile_shards.is_some() => {
                return Err("Message read writes require ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.draft_deletes => {
                return Err("Draft DELETE requires ZULIP_RUST_AMQP_URL".into());
            }
            None if settings
                .scheduled_writes
                .as_ref()
                .is_some_and(|s| s.send_cache.is_some()) =>
            {
                return Err("Sending messages requires ZULIP_RUST_AMQP_URL".into());
            }
            None if settings
                .scheduled_writes
                .as_ref()
                .is_some_and(|s| s.render_preview) =>
            {
                return Err("Message rendering requires ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.reminder_deletes => {
                return Err("Reminder DELETE requires ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.scheduled_message_deletes => {
                return Err("Scheduled message DELETE requires ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.scheduled_message_reschedules
                || settings.scheduled_writes.is_some() =>
            {
                return Err("Scheduled message rescheduling requires ZULIP_RUST_AMQP_URL".into());
            }
            None if settings.navigation_view_posts || settings.navigation_view_details => {
                return Err("Navigation view writes require ZULIP_RUST_AMQP_URL".into());
            }
            None => None,
        };
        let embedded_bots = settings
            .scheduled_writes
            .as_ref()
            .is_some_and(|config| config.native_embedded_bots);
        let generated_avatars = settings
            .avatar_upload
            .as_ref()
            .zip(settings.own_profile_rehearsal.as_ref())
            .and_then(|(upload, profiles)| {
                super::generated_avatar::GeneratedAvatars::for_local_storage(upload, profiles)
            })
            .map(Arc::new);
        Ok(Self {
            database: Arc::new(database),
            external_host: Arc::from(settings.external_host.to_ascii_lowercase()),
            emoji_url_base: settings.emoji_url_base.map(Arc::from),
            user_status_emoji: settings.user_status_emoji,
            presence_writes: settings.presence_writes,
            typing_channel_limit: settings.typing_channel_limit,
            message_read_mobile_shards: settings.message_read_mobile_shards,
            message_delete_mobile_shards: settings.message_delete_mobile_shards,
            push_registration_mobile_shards: settings.push_registration_mobile_shards,
            locales,
            rate_limiter,
            activity,
            native_events,
            alert_word_cache_manifest: settings.alert_word_cache_manifest.map(Arc::from),
            linkifier_cache_manifest: settings.linkifier_cache_manifest.map(Arc::from),
            realm_emoji_upload: settings.realm_emoji_upload.map(Arc::new),
            realm_emoji_cache_manifest: settings.realm_emoji_cache_manifest.map(Arc::from),
            user_settings_cache_manifest: settings.user_settings_cache_manifest.map(Arc::from),
            default_language_choices: settings
                .native_web_package
                .map(super::browser_login::available_languages)
                .transpose()?
                .map(Arc::new),
            api_key_cache_manifest: settings
                .api_key_cache_manifest
                .map(api_key_write::CacheManifest::load)
                .transpose()?
                .map(Arc::new),
            muted_user_cache_manifest: settings.muted_user_cache_manifest.map(Arc::from),
            message_interaction_cache_manifest: settings
                .message_interaction_cache_manifest
                .map(Arc::from),
            alert_word_lowercase,
            channel_topics_lowercase,
            sessions,
            own_profile_rehearsal: settings.own_profile_rehearsal.map(Arc::new),
            peer_profile_rehearsal: settings.peer_profile_rehearsal.map(Arc::new),
            peer_email_rehearsal: settings.peer_email_rehearsal.map(Arc::new),
            directory_rehearsal: settings.directory_rehearsal.map(Arc::new),
            channel_icon_rehearsal: settings.channel_icon_rehearsal.map(Arc::new),
            realm_asset_policy: settings.realm_asset_policy.map(Arc::new),
            user_name_cache: settings
                .user_name_cache_manifest
                .map(api_key_write::CacheManifest::load)
                .transpose()?
                .map(Arc::new),
            avatar_upload: settings.avatar_upload.map(Arc::new),
            channel_icon_upload: settings.channel_icon_upload.map(Arc::new),
            avatar_upload_cache: settings
                .avatar_upload_cache_manifest
                .map(api_key_write::CacheManifest::load)
                .transpose()?
                .map(Arc::new),
            avatar_reset_cache: settings
                .avatar_reset_cache_manifest
                .map(api_key_write::CacheManifest::load)
                .transpose()?
                .map(Arc::new),
            avatar_changes_disabled: settings.avatar_changes_disabled,
            generated_avatars: generated_avatars.clone(),
            user_deactivation_cache: settings
                .user_deactivation_cache_manifest
                .map(api_key_write::CacheManifest::load)
                .transpose()?
                .map(Arc::new),
            user_deactivation_session_cache_prefix: settings
                .user_deactivation_session_cache_prefix
                .filter(|prefix| !prefix.is_empty())
                .map(str::to_owned),
            user_reactivation_cache: settings
                .user_reactivation_cache_manifest
                .map(api_key_write::CacheManifest::load)
                .transpose()?
                .map(Arc::new),
            bot_settings_cache: settings
                .bot_settings_cache_manifest
                .map(api_key_write::CacheManifest::load)
                .transpose()?
                .map(Arc::new),
            realm_settings_cache: settings
                .realm_settings_cache_manifest
                .map(api_key_write::CacheManifest::load)
                .transpose()?
                .map(Arc::new),
            realm_asset_upload: settings.realm_asset_upload.map(Arc::new),
            realm_asset_cache: settings
                .realm_asset_cache_manifest
                .map(api_key_write::CacheManifest::load)
                .transpose()?
                .map(Arc::new),
            presence_rehearsal: settings.presence_rehearsal.map(Arc::new),
            realm_presence_rehearsal: settings.realm_presence_rehearsal.map(Arc::new),
            own_subscription_threshold: settings.own_subscription_threshold,
            own_subscription_write_limit: settings.own_subscription_write_limit,
            invite_resend_policy: settings.invite_resend_policy.map(Arc::new),
            video_call_policy: settings.video_call_policy.map(Arc::new),
            oauth_video_call_policy: settings.oauth_video_call_policy.map(Arc::new),
            event_register_policy: settings.event_register_policy.map(Arc::new),
            realm_deactivate_policy: settings.realm_deactivate_policy.map(Arc::new),
            onboarding_write_policy: settings.onboarding_write_policy.map(Arc::new),
            push_test_policy: settings.push_test_policy.map(Arc::new),
            push_e2ee_test_policy: settings.push_e2ee_test_policy.map(Arc::new),
            api_jwt_policy: settings.api_jwt_policy.map(Arc::new),
            password_api_key_policy: settings.password_api_key_policy.map(Arc::new),
            external_signup: external_signup.into(),
            ldap_directory: settings
                .ldap_policy
                .map(|(path, realm)| super::browser_ldap::Directory::load(path, realm))
                .transpose()?
                .map(Arc::new),
            dev_api_key_policy: settings.dev_api_key_policy.map(Arc::new),
            user_create_policy: settings
                .user_create_policy
                .map(|policy| Arc::new(policy.with_generated_avatars(generated_avatars.clone()))),
            bot_create_policy: settings.bot_create_policy.map(|policy| {
                Arc::new(
                    policy
                        .with_generated_avatars(generated_avatars)
                        .with_embedded_bots(embedded_bots),
                )
            }),
            invitation_policy: settings.invitation_policy.map(Arc::new),
            multiuse_invite_default_minutes: settings.multiuse_invite_default_minutes,
            local_export_origins: settings.local_export_origins.into(),
            realm_export_queue: settings.realm_export_queue,
            attachment_upload: settings.attachment_upload.map(Arc::new),
            attachment_storage: settings
                .attachment_delete_config
                .map(attachment_delete::Storage::from_file)
                .transpose()?
                .map(Arc::new),
            local_export_storage: settings
                .local_export_delete_root
                .map(LocalStorage::open)
                .transpose()?
                .map(Arc::new),
            thumbnail_readiness: settings.thumbnail_readiness.map(Arc::new),
            web_post_scheme: settings.web_post_scheme,
            saved_snippet_max_content_length: settings.saved_snippet_max_content_length,
            bot_storage_size_limit: settings.bot_storage_size_limit,
            draft_writes: settings.draft_writes.map(Arc::new),
            scheduled_writes: settings.scheduled_writes.map(|mut config| {
                config.alert_word_lowercase = config.alert_word_lowercase.or(send_alert_lowercase);
                config
            }),
            message_summary: settings.message_summary.map(Arc::new),
            channel_email: settings.channel_email,
        })
    }

    async fn read_realm_exports(
        &self,
        database: &Client,
        user_id: i32,
        realm_id: i32,
    ) -> Result<realm_exports::Outcome, ApiError> {
        let Some(origin) = self.local_export_origins.get(&realm_id) else {
            return Ok(realm_exports::Outcome::Delegate);
        };
        Ok(realm_exports::read(database, user_id, realm_id, origin).await?)
    }

    async fn update_dm_pin(&self, pin: Pin, user_id: i32, realm_id: i32) -> Result<(), ApiError> {
        let mut writer = self
            .database
            .writer()
            .await
            .map_err(ApiError::database_unavailable)?;
        let transaction = writer.transaction().await?;
        match pin.apply(&transaction, user_id).await? {
            dm_pin::Outcome::MissingConversation => Err(ApiError::DmConversationNotFound),
            dm_pin::Outcome::InconsistentSubscription => Err(ApiError::database_unavailable(
                "Could not update the direct-message conversation subscription",
            )),
            dm_pin::Outcome::Unchanged => {
                transaction.commit().await?;
                Ok(())
            }
            dm_pin::Outcome::Changed(event) => {
                let activity = self
                    .activity
                    .as_ref()
                    .expect("DM pin writes require RabbitMQ");
                let queue = activity
                    .notification_queue(realm_id, user_id)
                    .await
                    .ok_or(ApiError::NotificationUnavailable)?;
                transaction.commit().await?;
                activity.notify_user(queue, user_id, event).await.map_err(|error| {
                    eprintln!("Could not confirm direct-message pin notification for user {user_id}: {error}");
                    ApiError::NotificationUnavailable
                })
            }
        }
    }

    async fn update_user_status(
        &self,
        input: &StatusWrite,
        actor: i32,
        realm: i32,
        client: i32,
    ) -> Result<(), ApiError> {
        let mut writer = self
            .database
            .writer()
            .await
            .map_err(ApiError::database_unavailable)?;
        let transaction = writer.transaction().await?;
        let result = input
            .apply(
                &transaction,
                actor,
                realm,
                client,
                self.user_status_emoji.as_deref(),
            )
            .await?;
        let (event, recipients) = match result {
            user_status_write::Outcome::Updated { event, recipients } => (event, recipients),
            user_status_write::Outcome::Rejected(rejection) => {
                use crate::user_status::StatusUpdateError;
                use user_status_write::Rejection;
                return Err(match rejection {
                    Rejection::MissingUser => ApiError::MissingTargetUser,
                    Rejection::InactiveUser => ApiError::DeactivatedTargetUser,
                    Rejection::Restricted => ApiError::RestrictedTargetUser,
                    Rejection::Bot => ApiError::InvitationBot,
                    Rejection::InvalidEmoji(error) => ApiError::InvalidStatusEmoji(error),
                    Rejection::Invalid(StatusUpdateError::NoValues) => {
                        ApiError::BadRequest("Client did not pass any new values.")
                    }
                    Rejection::Invalid(StatusUpdateError::MissingEmojiName) => {
                        ApiError::BadRequest(
                            "Client must pass emoji_name if they pass either emoji_code or reaction_type.",
                        )
                    }
                });
            }
        };
        let publisher = self
            .activity
            .as_ref()
            .expect("user status writes require notifications");
        let queues = publisher
            .notification_queues(realm, &recipients)
            .await
            .ok_or(ApiError::NotificationUnavailable)?;
        transaction.commit().await?;
        publisher
            .notify_queues(queues, event)
            .await
            .map_err(|error| {
                eprintln!("Could not confirm user status notification for realm {realm}: {error}");
                ApiError::NotificationUnavailable
            })
    }

    async fn record_presence(
        &self,
        update: PresenceUpdate,
        user: i32,
        realm: i32,
        client: &str,
    ) -> Result<Option<super::realm_presence::Payload>, ApiError> {
        let policy = self
            .presence_writes
            .as_ref()
            .expect("presence writes configured");
        let micros = SystemTime::UNIX_EPOCH
            .elapsed()
            .ok()
            .and_then(|duration| u64::try_from(duration.as_micros()).ok())
            .ok_or(ApiError::DatabaseUnavailable)?;
        let now = SystemTime::UNIX_EPOCH + Duration::from_micros(micros);
        let outcome = {
            let mut writer = self
                .database
                .writer()
                .await
                .map_err(ApiError::database_unavailable)?;
            let tx = writer.transaction().await?;
            let outcome = update
                .apply(&tx, policy, user, realm, now, client == "ZulipDesktop")
                .await?;
            tx.commit().await?;
            outcome
        };
        let notice = match outcome {
            presence_write::Outcome::MissingActor => return Err(ApiError::MissingAuthentication),
            presence_write::Outcome::Bot => return Err(ApiError::InvitationBot),
            presence_write::Outcome::Accepted(notice) => notice,
        };
        let publisher = self
            .activity
            .as_ref()
            .expect("presence activity configured");
        if let Some(notice) = notice {
            self.send_presence_notice(notice, user, realm, policy, publisher)
                .await?;
        }
        if update.new_user_input {
            publisher
                .publish(
                    "user_activity_interval",
                    serde_json::json!({
                        "user_profile_id": user,
                        "time": micros as f64 / 1_000_000.0,
                    }),
                )
                .await
                .map_err(|error| {
                    eprintln!("Could not confirm presence activity interval: {error}");
                    ApiError::NotificationUnavailable
                })?;
        }
        let Some(selection) = update.selection else {
            return Ok(None);
        };
        let database = self
            .database
            .client()
            .await
            .map_err(ApiError::database_unavailable)?;
        let timing = super::realm_presence::Timing::now(policy.legacy_offset_seconds)
            .ok_or(ApiError::DatabaseUnavailable)?;
        match super::realm_presence::poll(
            database.as_ref(),
            user,
            realm,
            policy.visibility_limits,
            &timing,
            selection,
        )
        .await?
        {
            super::realm_presence::ReadOutcome::Present(payload) => Ok(Some(payload)),
            super::realm_presence::ReadOutcome::UnknownViewer => {
                Err(ApiError::MissingAuthentication)
            }
            super::realm_presence::ReadOutcome::Unsupported => Err(ApiError::DatabaseUnavailable),
        }
    }

    async fn send_presence_notice(
        &self,
        notice: presence_write::Notice,
        user: i32,
        realm: i32,
        policy: &PresenceWritePolicy,
        publisher: &ActivityPublisher,
    ) -> Result<(), ApiError> {
        let database = self
            .database
            .client()
            .await
            .map_err(ApiError::database_unavailable)?;
        let public = if policy.visibility_limits {
            let row = database.query_one(
                "SELECT u.is_bot OR EXISTS (
                    SELECT 1 FROM zulip.zerver_namedusergroup AS policy
                    WHERE policy.usergroup_ptr_id = r.can_access_all_users_group_id
                      AND policy.realm_id = r.id AND policy.is_system_group
                      AND policy.name = 'role:everyone'
                 )
                 FROM zulip.zerver_userprofile AS u JOIN zulip.zerver_realm AS r ON r.id = u.realm_id
                 WHERE u.id = $1 AND r.id = $2",
                &[&user, &realm],
            ).await?;
            row.try_get(0)?
        } else {
            true
        };
        let recipients = event_viewers(database.as_ref(), realm, user, public).await?;
        if recipients.len() > policy.event_limit {
            return Ok(());
        }
        let queues = publisher
            .notification_queues(realm, &recipients)
            .await
            .ok_or(ApiError::NotificationUnavailable)?;
        let event = notice
            .event(user, policy)
            .ok_or(ApiError::NotificationUnavailable)?;
        publisher
            .notify_queues(queues, event)
            .await
            .map_err(|error| {
                eprintln!("Could not confirm presence notification for realm {realm}: {error}");
                ApiError::NotificationUnavailable
            })
    }

    async fn prepare_bot_read(
        &self,
        endpoint: Endpoint,
        database: &Client,
        actor: i32,
        realm: i32,
    ) -> Result<Option<bot_reads::Outcome>, ApiError> {
        let result = match endpoint {
            Endpoint::Bots => {
                let avatars = self
                    .own_profile_rehearsal
                    .as_deref()
                    .or(self.peer_profile_rehearsal.as_deref());
                bot_reads::list(database, actor, realm, avatars).await?
            }
            Endpoint::BotKey(id) => bot_reads::key(database, actor, realm, id).await?,
            _ => return Ok(None),
        };
        Ok(Some(result))
    }

    async fn prepare_message_fetch(
        &self,
        user: i32,
        realm: i32,
        client: &str,
        query: Option<&str>,
    ) -> Result<Option<serde_json::Value>, ApiError> {
        let avatars = self
            .own_profile_rehearsal
            .as_deref()
            .or(self.peer_profile_rehearsal.as_deref());
        let (Some(avatars), Some(selection)) =
            (avatars, message_fetch_read::Selection::from_query(query))
        else {
            return Ok(None);
        };
        let mut reader = self
            .database
            .snapshot_reader(user)
            .await
            .map_err(ApiError::database_unavailable)?;
        let transaction = reader
            .build_transaction()
            .read_only(true)
            .isolation_level(tokio_postgres::IsolationLevel::RepeatableRead)
            .start()
            .await?;
        let results = selection
            .read(&transaction, user, realm, client, avatars)
            .await?;
        transaction.commit().await?;
        Ok(results)
    }

    async fn prepare_public_message_fetch(
        &self,
        subdomain: &str,
        client: &str,
        query: Option<&str>,
    ) -> Result<Option<String>, ApiError> {
        use message_fetch_read::{PublicPage, PublicSelection};

        let Some(policy) = self
            .directory_rehearsal
            .as_ref()
            .filter(|policy| policy.server_public_streams)
        else {
            return Ok(None);
        };
        let Some(selection) = PublicSelection::from_query(query) else {
            return Err(ApiError::MissingAuthentication);
        };
        let mut reader = self
            .database
            .snapshot_reader(0)
            .await
            .map_err(ApiError::database_unavailable)?;
        let transaction = reader
            .build_transaction()
            .read_only(true)
            .isolation_level(tokio_postgres::IsolationLevel::RepeatableRead)
            .start()
            .await?;
        let page = selection
            .read(&transaction, subdomain, client, &policy.presentation)
            .await?;
        transaction.commit().await?;
        match page {
            PublicPage::AuthenticationRequired => Err(ApiError::MissingAuthentication),
            PublicPage::UnknownChannel => Err(ApiError::BadRequest("Unknown web-public channel")),
            PublicPage::Unsupported => Ok(None),
            PublicPage::Present(page) => message_page_response(page, query).map(Some),
        }
    }

    async fn prepare_message_summary(
        &self,
        user: i32,
        realm: i32,
        query: Option<&str>,
        language: &str,
    ) -> Result<message_summary::Preparation, ApiError> {
        use message_summary::{Access, Preparation};
        let policy = self
            .message_summary
            .as_ref()
            .expect("message summary configured");
        let unsupported = || {
            if policy.uses_native_renderer() {
                Preparation::Reject("Unsupported message summary request")
            } else {
                Preparation::Delegate
            }
        };
        let Some(selection) = message_fetch_read::SummarySelection::from_query(query) else {
            return Ok(unsupported());
        };
        let mut reader = self
            .database
            .snapshot_reader(user)
            .await
            .map_err(ApiError::database_unavailable)?;
        let transaction = reader
            .build_transaction()
            .read_only(true)
            .isolation_level(tokio_postgres::IsolationLevel::RepeatableRead)
            .start()
            .await?;
        let prepared = match policy.access(&transaction, user, realm).await? {
            Access::Delegate => Preparation::Delegate,
            Access::Denied => Preparation::Reject("Insufficient permission"),
            Access::LimitReached => Preparation::Reject("Reached monthly limit for AI credits."),
            Access::Allowed {
                sender_visibility_group,
            } => match selection
                .read(
                    &transaction,
                    user,
                    realm,
                    sender_visibility_group,
                    self.locales.gettext(language, "Unknown user"),
                )
                .await?
            {
                None => unsupported(),
                Some(messages) if messages.is_empty() => {
                    Preparation::Reject("No messages in conversation to summarize")
                }
                Some(messages) => Preparation::Request(selection, messages),
            },
        };
        transaction.commit().await?;
        Ok(prepared)
    }

    async fn render_native_summary(
        &self,
        user: i32,
        realm: i32,
        content: &str,
    ) -> Result<String, ApiError> {
        let config = self
            .scheduled_writes
            .as_ref()
            .expect("native summary requires the message renderer");
        let content: String = content
            .trim()
            .chars()
            .take(config.max_message_length)
            .collect();
        let fallback = || {
            format!(
                "<p>{}</p>",
                crate::markdown_code::escape_code(&content).replace('\n', "<br>\n")
            )
        };
        let mut reader = self
            .database
            .snapshot_reader(user)
            .await
            .map_err(ApiError::database_unavailable)?;
        let transaction = reader.build_transaction().read_only(true).start().await?;
        let rendered = if let Some(snapshot) =
            message_render::Snapshot::load(&transaction, config, realm, user, &content).await?
        {
            let origin = config.realm_urls.get(&realm).map(String::as_str);
            snapshot
                .render(content.clone(), origin, &snapshot.rules()?)
                .map(|body| body.html)
        } else {
            None
        };
        transaction.commit().await?;
        Ok(rendered.unwrap_or_else(fallback))
    }

    async fn prepare_message_flags_narrow(
        &self,
        selection: &message_fetch_read::FlagSelection,
        user: i32,
        realm: i32,
    ) -> Result<Option<message_fetch_read::Window>, ApiError> {
        let mut reader = self
            .database
            .snapshot_reader(user)
            .await
            .map_err(ApiError::database_unavailable)?;
        let transaction = reader
            .build_transaction()
            .read_only(true)
            .isolation_level(tokio_postgres::IsolationLevel::RepeatableRead)
            .start()
            .await?;
        let window = selection.read(&transaction, user, realm).await?;
        transaction.commit().await?;
        Ok(window)
    }

    async fn prepare_message_render(
        &self,
        realm: i32,
        actor: i32,
        input: &message_render::Input,
    ) -> Result<Option<message_render::Preview>, ApiError> {
        let config = self
            .scheduled_writes
            .as_ref()
            .expect("message rendering configured");
        let mut connection = self
            .database
            .writer()
            .await
            .map_err(ApiError::database_unavailable)?;
        let transaction = connection
            .build_transaction()
            .read_only(true)
            .start()
            .await?;
        let preview = message_render::preview(&transaction, config, realm, actor, input).await?;
        transaction.commit().await?;
        Ok(preview)
    }

    async fn save_user_topic(
        &self,
        input: TopicUpdate<'_>,
        user_id: i32,
        realm_id: i32,
    ) -> Result<(), ApiError> {
        let mut writer = self
            .database
            .writer()
            .await
            .map_err(ApiError::database_unavailable)?;
        let transaction = writer.transaction().await?;
        match input.apply(&transaction, user_id, realm_id).await? {
            user_topics::Outcome::InvalidChannel(error) => Err(match error {
                user_topics::ChannelError::InvalidId => ApiError::InvalidChannelId,
                user_topics::ChannelError::InvalidName(name) => {
                    ApiError::InvalidChannelName(name.to_owned())
                }
                user_topics::ChannelError::NotMuted => ApiError::BadRequest("Topic is not muted"),
            }),
            user_topics::Outcome::Unchanged => {
                transaction.commit().await?;
                Ok(())
            }
            user_topics::Outcome::Changed(events) => {
                let activity = self
                    .activity
                    .as_ref()
                    .expect("user-topic writes require RabbitMQ");
                let queue = activity
                    .notification_queue(realm_id, user_id)
                    .await
                    .ok_or(ApiError::NotificationUnavailable)?;
                transaction.commit().await?;
                for event in events {
                    activity.notify_user(queue, user_id, event).await.map_err(|error| {
                        eprintln!("Could not confirm topic visibility notification for user {user_id}: {error}");
                        ApiError::NotificationUnavailable
                    })?;
                }
                Ok(())
            }
        }
    }

    async fn authenticate(
        &self,
        headers: &HeaderMap,
    ) -> Result<(Arc<Client>, AuthenticatedUser), ApiError> {
        let subdomain = subdomain(headers, &self.external_host).ok_or(ApiError::InvalidHost)?;
        let auth = credentials(headers)?;
        let database = self
            .database
            .client()
            .await
            .map_err(ApiError::database_unavailable)?;
        let user = database
            .query_opt(
                "SELECT u.id, u.realm_id, u.delivery_email, u.is_active, u.bot_type, u.is_bot, u.rate_limits,
                        r.string_id, r.deactivated
                 FROM zulip.zerver_userprofile AS u
                 JOIN zulip.zerver_realm AS r ON r.id = u.realm_id
                 WHERE u.api_key = $1",
                &[&auth.key],
            )
            .await?
            .ok_or(ApiError::Unauthorized("Invalid API key"))?;
        let email: &str = user.try_get("delivery_email")?;
        if email.to_lowercase() != auth.email.to_lowercase() {
            return Err(ApiError::Unauthorized("Invalid API key"));
        }
        if user.try_get("deactivated")? {
            return Err(ApiError::Unauthorized(
                "This organization has been deactivated",
            ));
        }
        if !user.try_get::<_, bool>("is_active")? {
            return Err(ApiError::Unauthorized("Account is deactivated"));
        }
        if user.try_get::<_, &str>("string_id")? != subdomain {
            return Err(ApiError::Unauthorized(
                "Account is not associated with this subdomain",
            ));
        }
        if user.try_get::<_, Option<i16>>("bot_type")? == Some(INCOMING_WEBHOOK_BOT) {
            return Err(ApiError::Unauthorized(
                "This API is not available to incoming webhook bots.",
            ));
        }

        let user = AuthenticatedUser {
            id: user.try_get("id")?,
            realm_id: user.try_get("realm_id")?,
            rate_limits: user.try_get("rate_limits")?,
            is_bot: user.try_get("is_bot")?,
        };
        Ok((database, user))
    }

    async fn change_alert_words(
        &self,
        form: &Form,
        user_id: i32,
        realm_id: i32,
        adding: bool,
    ) -> Result<(), ApiError> {
        let lowercase = self
            .alert_word_lowercase
            .as_deref()
            .expect("alert-word write route configured");
        let mut words =
            alert_words::parse_words(form, adding.then_some(100)).map_err(ApiError::Form)?;
        if !adding {
            for word in &mut words {
                *word = lowercase.lower(word);
            }
        }
        let manifest = self
            .alert_word_cache_manifest
            .as_deref()
            .expect("alert-word writes require a cache manifest");
        let activity = self
            .activity
            .as_ref()
            .expect("alert-word writes require RabbitMQ");
        let queue = activity
            .notification_queue(realm_id, user_id)
            .await
            .ok_or(ApiError::NotificationUnavailable)?;

        let remaining = {
            let mut writer = self
                .database
                .writer()
                .await
                .map_err(ApiError::database_unavailable)?;
            let result = if adding {
                alert_words::add(&mut writer, manifest, user_id, realm_id, &words, lowercase).await
            } else {
                alert_words::remove(&mut writer, manifest, user_id, realm_id, &words).await
            };
            result.map_err(|error| {
                if error.is::<io::Error>() {
                    eprintln!("Alert-word cache invalidation failed: {error}");
                    ApiError::AlertWordCacheUnavailable
                } else {
                    ApiError::database_unavailable(error)
                }
            })?
        };
        activity
            .notify_user(
                queue,
                user_id,
                serde_json::json!({
                    "type": "alert_words",
                    "alert_words": remaining,
                }),
            )
            .await
            .map_err(|error| {
                eprintln!("Could not confirm alert-word notification: {error}");
                ApiError::NotificationUnavailable
            })
    }

    async fn limit(
        &self,
        user_id: i32,
        rules: &str,
        result: &mut Option<RateLimit>,
    ) -> Result<(), ApiError> {
        if let Some(limiter) = &self.rate_limiter {
            let limit = limiter.check(user_id, rules).await.map_err(|error| {
                eprintln!("User read rate limit check failed: {error}");
                ApiError::RateLimiterUnavailable
            })?;
            let retry = limit.retry_after;
            *result = Some(limit);
            if let Some(seconds) = retry {
                return Err(ApiError::RateLimited(seconds));
            }
        }
        Ok(())
    }

    async fn mark_channel_read(
        &self,
        selection: &ChannelReadSelection,
        user: i32,
        realm: i32,
    ) -> Result<(), ApiError> {
        let mut writer = self
            .database
            .writer()
            .await
            .map_err(ApiError::database_unavailable)?;
        let transaction = writer.transaction().await?;
        let updates = match selection.apply(&transaction, user, realm).await? {
            MarkReadOutcome::MissingActor => return Err(ApiError::MissingAuthentication),
            MarkReadOutcome::MissingChannel => return Err(ApiError::InvalidChannelId),
            MarkReadOutcome::MissingTopic(topic) => return Err(ApiError::MissingReadTopic(topic)),
            MarkReadOutcome::Updated(updates) => updates,
        };
        let Some(updates) = updates else {
            transaction.commit().await?;
            return Ok(());
        };
        let publisher = self
            .activity
            .as_ref()
            .expect("message read activity configured");
        let queue = publisher
            .notification_queue(realm, user)
            .await
            .ok_or(ApiError::NotificationUnavailable)?;
        transaction.commit().await?;
        self.notify_read(publisher, queue, user, updates).await
    }

    async fn mark_all_read(&self, user: i32, realm: i32) -> Result<bool, ApiError> {
        let start = Instant::now();
        let publisher = self
            .activity
            .as_ref()
            .expect("message read activity configured");
        let queue = publisher
            .notification_queue(realm, user)
            .await
            .ok_or(ApiError::NotificationUnavailable)?;
        let mut writer = self
            .database
            .writer()
            .await
            .map_err(ApiError::database_unavailable)?;
        let transaction = writer.transaction().await?;
        let push_updates = message_read_all::clear_existing_pushes(&transaction, user).await?;
        transaction.commit().await?;
        Self::notify_push_removal(
            publisher,
            user,
            push_updates,
            self.message_read_mobile_shards,
        )
        .await?;

        loop {
            if start.elapsed() >= Duration::from_secs(50) {
                return Ok(false);
            }
            let transaction = writer.transaction().await?;
            let more = message_read_all::update_batch(&transaction, user, realm).await?;
            transaction.commit().await?;
            if !more {
                break;
            }
        }
        publisher
            .notify_user(queue, user, message_read_all::completed_event())
            .await
            .map_err(|error| {
                eprintln!("Could not confirm mark-all-read notification for user {user}: {error}");
                ApiError::NotificationUnavailable
            })?;
        Ok(true)
    }

    async fn notify_read(
        &self,
        publisher: &ActivityPublisher,
        queue: &str,
        user: i32,
        updates: message_read_write::Delivery,
    ) -> Result<(), ApiError> {
        publisher
            .notify_user(queue, user, updates.event)
            .await
            .map_err(|error| {
                eprintln!("Could not confirm message read notification for user {user}: {error}");
                ApiError::NotificationUnavailable
            })?;
        Self::notify_push_removal(
            publisher,
            user,
            updates.push_message_ids,
            self.message_read_mobile_shards,
        )
        .await
    }

    async fn notify_push_removal(
        publisher: &ActivityPublisher,
        user: i32,
        message_ids: Vec<i32>,
        shards: Option<NonZeroU32>,
    ) -> Result<(), ApiError> {
        if !message_ids.is_empty() {
            let shards = shards.expect("mobile notifications configured");
            let queue = message_read_write::mobile_queue_name(user as u32 % shards, shards);
            let notice = serde_json::json!({
                "type": "remove",
                "user_profile_id": user,
                "message_ids": message_ids,
            });
            publisher.publish(&queue, notice).await.map_err(|error| {
                eprintln!("Could not confirm mobile notification removal for user {user}: {error}");
                ApiError::NotificationUnavailable
            })?;
        }
        Ok(())
    }

    async fn update_message_flags(
        &self,
        change: &MessageFlagChange,
        user: i32,
        realm: i32,
    ) -> Result<(usize, Vec<i32>), ApiError> {
        let publisher = self
            .activity
            .as_ref()
            .expect("message flag activity configured");
        let queue = publisher
            .notification_queue(realm, user)
            .await
            .ok_or(ApiError::NotificationUnavailable)?;
        let mut writer = self
            .database
            .writer()
            .await
            .map_err(ApiError::database_unavailable)?;
        let transaction = writer.transaction().await?;
        let (updates, ignored, changed) = match change
            .apply(
                &transaction,
                user,
                realm,
                self.channel_topics_lowercase.as_deref(),
            )
            .await?
        {
            message_flag_write::Outcome::InvalidMessage => return Err(ApiError::InvalidMessage),
            message_flag_write::Outcome::Updated(updates, ignored, changed) => {
                (updates, ignored, changed)
            }
        };
        transaction.commit().await?;
        self.notify_read(publisher, queue, user, updates).await?;
        Ok((changed, ignored))
    }

    async fn update_subscription_settings(
        &self,
        changes: &[SubscriptionChange],
        user: i32,
        realm: i32,
    ) -> Result<(), ApiError> {
        if changes.is_empty() {
            return Ok(());
        }
        let publisher = self
            .activity
            .as_ref()
            .expect("subscription activity configured");
        let mut writer = self
            .database
            .writer()
            .await
            .map_err(ApiError::database_unavailable)?;
        for change in changes {
            // Django commits each entry separately, so earlier changes survive a later
            // error accessing a channel in the same request.
            let transaction = writer.transaction().await?;
            let events = match change.apply(&transaction, user, realm).await? {
                subscription_write::Outcome::MissingActor => {
                    return Err(ApiError::MissingAuthentication);
                }
                subscription_write::Outcome::MissingChannel => {
                    return Err(ApiError::InvalidChannelId);
                }
                subscription_write::Outcome::NotSubscribed => {
                    return Err(ApiError::SubscriptionRequired(change.stream));
                }
                subscription_write::Outcome::Changed(events) => events,
            };
            let queue = publisher
                .notification_queue(realm, user)
                .await
                .ok_or(ApiError::NotificationUnavailable)?;
            transaction.commit().await?;
            for event in events {
                publisher
                    .notify_user(queue, user, event)
                    .await
                    .map_err(|error| {
                        eprintln!(
                            "Could not confirm subscription notification for user {user}: {error}"
                        );
                        ApiError::NotificationUnavailable
                    })?;
            }
        }
        Ok(())
    }

    async fn update_muted_user(
        &self,
        change: MutedUserChange,
        user: i32,
        realm: i32,
    ) -> Result<(), ApiError> {
        use muted_user_write::Outcome;
        let mut writer = self
            .database
            .writer()
            .await
            .map_err(ApiError::database_unavailable)?;
        let transaction = writer.transaction().await?;
        let (event, read) = match change.apply(&transaction, user, realm).await? {
            Outcome::MissingUser => return Err(ApiError::MissingTargetUser),
            Outcome::SelfMute => return Err(ApiError::CannotMuteSelf),
            Outcome::AlreadyMuted => return Err(ApiError::UserAlreadyMuted),
            Outcome::NotMuted => return Err(ApiError::UserNotMuted),
            Outcome::Updated { event, read } => (event, read),
        };
        let publisher = self.activity.as_ref().expect("mute activity configured");
        let queue = publisher
            .notification_queue(realm, user)
            .await
            .ok_or(ApiError::NotificationUnavailable)?;
        let manifest = self
            .muted_user_cache_manifest
            .as_ref()
            .expect("muted user cache configured");
        let cache_error = |error| {
            eprintln!(
                "Could not invalidate mute cache for user {}: {error}",
                change.target
            );
            ApiError::MutedUserCacheUnavailable
        };
        realm_cache::invalidate(manifest, Entries::MutedUsers, change.target)
            .await
            .map_err(cache_error)?;
        transaction.commit().await?;
        let invalidation = realm_cache::invalidate(manifest, Entries::MutedUsers, change.target)
            .await
            .map_err(cache_error);
        if let Some(read) = read {
            self.notify_read(publisher, queue, user, read).await?;
        }
        publisher
            .notify_user(queue, user, event)
            .await
            .map_err(|error| {
                eprintln!("Could not confirm mute notification for user {user}: {error}");
                ApiError::NotificationUnavailable
            })?;
        invalidation
    }

    async fn save_user_settings(
        &self,
        change: &UserSettingsChange,
        user: i32,
        realm: i32,
    ) -> Result<bool, ApiError> {
        let fields: Vec<_> = change.setting_names().collect();
        if fields.is_empty() {
            return Ok(false);
        }
        let mut writer = self
            .database
            .writer()
            .await
            .map_err(ApiError::database_unavailable)?;
        let mut changed = false;
        if change.is_general() {
            for field in fields {
                changed |= self
                    .save_user_settings_in_transaction(
                        change,
                        writer.transaction().await?,
                        user,
                        realm,
                        &[field],
                    )
                    .await?;
            }
        } else {
            self.save_user_settings_in_transaction(
                change,
                writer.transaction().await?,
                user,
                realm,
                &fields,
            )
            .await?;
        }
        Ok(changed)
    }

    async fn save_user_settings_in_transaction(
        &self,
        change: &UserSettingsChange,
        transaction: tokio_postgres::Transaction<'_>,
        user: i32,
        realm: i32,
        fields: &[&'static str],
    ) -> Result<bool, ApiError> {
        let cache = UserCache::prepare(&transaction, user, realm, change.is_general())
            .await?
            .ok_or(ApiError::MissingAuthentication)?;
        let mut events = Vec::new();
        for field in fields {
            events.extend(change.update(&transaction, user, realm, field).await?);
        }
        let changed = !events.is_empty();
        if change.is_general() && !changed {
            transaction.commit().await?;
            return Ok(false);
        }
        let path = self
            .user_settings_cache_manifest
            .as_ref()
            .expect("settings cache configured");
        let invalidate = |error| {
            eprintln!("Could not invalidate profile cache for user {user}: {error}");
            ApiError::UserSettingsCacheUnavailable
        };
        cache.invalidate(path).await.map_err(invalidate)?;
        transaction.commit().await?;
        let invalidation = cache.invalidate(path).await.map_err(invalidate);
        if !events.is_empty() {
            let publisher = self.activity.as_ref().expect("setting activity configured");
            let queue = publisher
                .notification_queue(realm, user)
                .await
                .ok_or(ApiError::NotificationUnavailable)?;
            for event in events {
                publisher
                    .notify_user(queue, user, event)
                    .await
                    .map_err(|error| {
                        eprintln!(
                            "Could not confirm settings notification for user {user}: {error}"
                        );
                        ApiError::NotificationUnavailable
                    })?;
            }
        }
        invalidation.map(|()| changed)
    }

    async fn invalidate_realm_emoji_cache(&self, realm: i32) -> Result<(), ApiError> {
        let manifest = self
            .realm_emoji_cache_manifest
            .as_ref()
            .expect("emoji cache manifest configured");
        realm_cache::invalidate(manifest, Entries::Emoji, realm)
            .await
            .map_err(|error| {
                eprintln!("Could not invalidate emoji cache for realm {realm}: {error}");
                ApiError::RealmEmojiCacheUnavailable
            })
    }

    async fn record_activity(
        &self,
        database: &Client,
        user_id: i32,
        activity_name: &str,
        client: &str,
    ) -> Result<Option<i32>, ApiError> {
        if let Some(activity) = &self.activity {
            let client_id = activity
                .record(database, user_id, activity_name, client)
                .await
                .map_err(|error| {
                    eprintln!("User read activity failed: {error}");
                    ApiError::ActivityUnavailable
                })?;
            return Ok(Some(client_id));
        }
        Ok(None)
    }
}

struct AuthenticatedUser {
    id: i32,
    realm_id: i32,
    rate_limits: String,
    is_bot: bool,
}

pub(super) fn valid_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 63
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

fn subdomain(headers: &HeaderMap, external_host: &str) -> Option<String> {
    let mut hosts = headers.get_all(header::HOST).iter();
    let host: Authority = hosts.next()?.to_str().ok()?.parse().ok()?;
    if hosts.next().is_some() || host.as_str().contains('@') {
        return None;
    }
    let host = host.host().to_ascii_lowercase();
    if host == external_host {
        return Some(String::new());
    }
    let (subdomain, domain) = host.split_once('.')?;
    if domain != external_host || !valid_label(subdomain) {
        return None;
    }
    Some(if subdomain == "www" {
        String::new()
    } else {
        subdomain.to_owned()
    })
}

struct Credentials {
    email: String,
    key: String,
}

fn credentials(headers: &HeaderMap) -> Result<Credentials, ApiError> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let Some(header) = values.next() else {
        return Err(ApiError::MissingAuthentication);
    };
    let malformed = || ApiError::Unauthorized("Invalid authorization header for basic auth");
    let mut fields = header.to_str().map_err(|_| malformed())?.split_whitespace();
    let (Some(scheme), Some(encoded), None, None) =
        (fields.next(), fields.next(), fields.next(), values.next())
    else {
        return Err(malformed());
    };
    if !scheme.eq_ignore_ascii_case("basic") {
        return Err(ApiError::BadRequest(
            "This endpoint requires HTTP basic authentication.",
        ));
    }
    let decoded = STANDARD.decode(encoded).map_err(|_| malformed())?;
    let decoded = std::str::from_utf8(&decoded).map_err(|_| malformed())?;
    let (email, key) = decoded.split_once(':').ok_or_else(malformed)?;
    if key.contains(':') {
        return Err(malformed());
    }
    let key = key.trim();
    if key.len() != 32 || !key.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        return Err(ApiError::Unauthorized("Malformed API key"));
    }
    Ok(Credentials {
        email: email.trim().to_owned(),
        key: key.to_owned(),
    })
}

enum ApiError {
    InvalidVideoProvider(i16),
    VideoCall(video_call_create::Provider, video_call_create::Failure),
    OAuthVideoCall(oauth_video_call::Provider, oauth_video_call::Failure),
    PushTest(push_test::Failure),
    E2eePushTest(push_e2ee_test::Failure),
    MissingAuthentication,
    Csrf(String),
    Unauthorized(&'static str),
    BadRequest(&'static str),
    InvalidStatusEmoji(InvalidEmoji),
    UserGroupGuest,
    InvitationBot,
    AdministratorRequired,
    InvalidUserGroup,
    DeactivatedUserGroup,
    MissingTargetUser,
    MissingBot,
    InvalidSubscriberMode,
    NoPresenceData(String),
    DeactivatedTargetUser,
    RestrictedTargetUser,
    BotRequired,
    BotStorageKeyNotFound,
    BotStorageLimitExceeded { excess: i128, limit: u64 },
    InvalidNavigationView(&'static str),
    InvalidChannelName(String),
    RealmDomainDuplicate(String),
    RealmDomainMissing(String),
    RealmPlaygroundDuplicate,
    RealmSettingError(&'static str),
    MissingProfileField(i64),
    LinkifierDuplicatePattern,
    LinkifierCacheUnavailable,
    RealmEmojiCacheUnavailable,
    UserSettingsCacheUnavailable,
    MutedUserCacheUnavailable,
    MessageCacheUnavailable,
    PreviousMessageContentMismatch,
    ReactionAlreadyExists,
    ReactionDoesNotExist,
    CannotMuteSelf,
    UserAlreadyMuted,
    UserNotMuted,
    RealmOwnerRequired,
    InvalidChannelId,
    SubscriptionRequired(i64),
    MissingReadTopic(String),
    InvalidTopicVisibilityPolicy,
    ChannelListMissingBotOwner,
    MessageSummaryFailed,
    InvalidMessage,
    AttachmentMissing,
    AttachmentForbidden,
    MessageHistoryDisabled,
    ReadReceiptsDisabled,
    PublicSubscribersUnavailable,
    PrivateSubscribersUnavailable,
    NavigationViewNotFound,
    DeactivatedUser,
    DeactivatedRealm,
    InvalidHost,
    DatabaseUnavailable,
    RateLimiterUnavailable,
    ActivityUnavailable,
    NotificationUnavailable,
    AlertWordCacheUnavailable,
    Form(FormError),
    UnsupportedMethodOverride(Endpoint),
    SnippetNotFound,
    DraftSyncDisabled,
    DraftNotFound,
    DraftSchema(drafts::SchemaError),
    DraftWrite(draft_writes::WriteError),
    DmConversationNotFound,
    ScheduledJobNotFound(JobKind),
    ScheduledMessageAlreadySent,
    ScheduledBadRequest(&'static str),
    ScheduledParameter(ParameterError),
    ScheduledInvalidUser(i32),
    ScheduledDeactivatedUser(String),
    ScheduledGroupMentionDenied(String),
    ScheduledChannel(ChannelError),
    ScheduledDeliveryTimeNotInFuture,
    RateLimited(f64),
}

impl From<realm_settings_write::Error> for ApiError {
    fn from(error: realm_settings_write::Error) -> Self {
        match error {
            realm_settings_write::Error::Database(error) => Self::from(error),
            realm_settings_write::Error::AdministratorRequired => Self::AdministratorRequired,
            realm_settings_write::Error::OwnerRequired => Self::RealmOwnerRequired,
            realm_settings_write::Error::Reconcile(error) => Self::database_unavailable(error),
            realm_settings_write::Error::InvalidVideoProvider(id) => Self::InvalidVideoProvider(id),
        }
    }
}

impl From<tokio_postgres::Error> for ApiError {
    fn from(error: tokio_postgres::Error) -> Self {
        Self::database_unavailable(error)
    }
}

impl From<draft_writes::WriteError> for ApiError {
    fn from(error: draft_writes::WriteError) -> Self {
        match error {
            draft_writes::WriteError::Database(error) => Self::from(error),
            other => Self::DraftWrite(other),
        }
    }
}

fn group_detail_error(error: DetailReadError, parameter: &'static str) -> ApiError {
    match error {
        DetailReadError::Request(error) => group_read_error(error, parameter),
        DetailReadError::InvalidGroup => ApiError::InvalidUserGroup,
        DetailReadError::DeactivatedGroup => ApiError::DeactivatedUserGroup,
        DetailReadError::MissingTargetUser => ApiError::MissingTargetUser,
        DetailReadError::DeactivatedTargetUser => ApiError::DeactivatedTargetUser,
    }
}

fn group_read_error(error: GroupReadError, parameter: &'static str) -> ApiError {
    match error {
        GroupReadError::Guest => ApiError::UserGroupGuest,
        GroupReadError::InvalidJson => ApiError::Form(FormError::InvalidJson(parameter)),
        GroupReadError::ExpectedBoolean => ApiError::Form(FormError::ExpectedBoolean(parameter)),
        GroupReadError::MalformedQuery => ApiError::Form(FormError::Malformed),
        // The previously authenticated account or realm assignment may no
        // longer be available by the time we load its current role. Fail closed.
        GroupReadError::PrincipalUnavailable => ApiError::MissingAuthentication,
        GroupReadError::Database(error) => ApiError::database_unavailable(error),
    }
}

fn draft_schema_error(parameter: &'static str, error: ParseError) -> ApiError {
    match error {
        ParseError::Unsupported => ApiError::Form(FormError::InvalidJson(parameter)),
        ParseError::Schema(kind, path) => {
            ApiError::DraftSchema(drafts::SchemaError::new(parameter, kind, path))
        }
    }
}

fn bot_access_error(outcome: bot_reads::Outcome) -> ApiError {
    use bot_reads::Outcome;
    match outcome {
        Outcome::Guest => ApiError::UserGroupGuest,
        Outcome::Bot => ApiError::InvitationBot,
        Outcome::MissingActor => ApiError::MissingAuthentication,
        Outcome::MissingBot => ApiError::MissingBot,
        Outcome::Restricted => ApiError::RestrictedTargetUser,
        Outcome::OwnerRequired => ApiError::RealmOwnerRequired,
        Outcome::Delegate => unreachable!("delegated before accounting"),
        Outcome::List(_) | Outcome::Key(_) => ApiError::DatabaseUnavailable,
    }
}

impl ApiError {
    fn database_unavailable(error: impl Display) -> Self {
        eprintln!("User read PostgreSQL request failed: {error}");
        Self::DatabaseUnavailable
    }
}

fn prefers_html(headers: &HeaderMap) -> bool {
    let Some(accept) = headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    super::accept::preference(accept, "text/html")
        > super::accept::preference(accept, "application/json")
}

pub(super) async fn get(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    respond(state, peer, uri, headers, None, None).await
}

pub(super) async fn get_realm_asset(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let response = respond(state, peer, uri, headers, None, None).await;
    if method == Method::HEAD && response.status() == StatusCode::FOUND {
        // Django's HEAD redirect omits Content-Length. Axum sets it from
        // the size hint before stripping the body.
        return response.map(|body| Body::from_stream(body.into_data_stream()));
    }
    response
}

pub(super) async fn get_group_detail(
    State(state): State<UserReads>,
    Extension(kind): Extension<DetailKind>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    // Django's int path converter accepts one or more ASCII decimal digits.
    // Keep an overflowing numeric path distinguishable from an unmatched path.
    if !numeric_group_path(&id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let endpoint = Endpoint::GroupDetail(kind, id.parse().ok());
    respond(state, peer, uri, headers, None, Some(endpoint)).await
}

fn numeric_group_path(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit())
}

pub(super) async fn get_group_membership(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path((group_id, target_id)): Path<(String, String)>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if !numeric_group_path(&group_id) || !numeric_group_path(&target_id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let endpoint = Endpoint::GroupMembership(group_id.parse().ok(), target_id.parse().ok());
    respond(state, peer, uri, headers, None, Some(endpoint)).await
}

pub(super) async fn get_channel_topics(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(channel_id): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if !numeric_group_path(&channel_id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let endpoint = Endpoint::ChannelTopics(channel_id.parse().ok());
    respond(state, peer, uri, headers, None, Some(endpoint)).await
}

pub(super) async fn get_channel_icon(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if !numeric_group_path(&id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    respond(
        state,
        peer,
        uri,
        headers,
        None,
        Some(Endpoint::ChannelIcon(id.parse().ok())),
    )
    .await
}

pub(super) async fn get_peer_profile(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let endpoint = if numeric_group_path(&id) && state.peer_profile_rehearsal.is_some() {
        Endpoint::NumericPeerProfile(id.parse().ok())
    } else if !numeric_group_path(&id)
        && id != "me"
        && !id.contains('/')
        && state.peer_email_rehearsal.is_some()
    {
        Endpoint::EmailPeerProfile
    } else {
        return StatusCode::NOT_FOUND.into_response();
    };
    respond_with_target(state, peer, uri, headers, None, Some(endpoint), Some(&id)).await
}

pub(super) async fn get_own_profile(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    respond(state, peer, uri, headers, None, Some(Endpoint::OwnProfile)).await
}

pub(super) async fn get_single_presence(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(who): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    respond_with_target(
        state,
        peer,
        uri,
        headers,
        None,
        Some(Endpoint::SinglePresence),
        Some(&who),
    )
    .await
}

pub(super) async fn get_user_status(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if !numeric_group_path(&id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let endpoint = Endpoint::UserStatus(id.parse().ok());
    respond(state, peer, uri, headers, None, Some(endpoint)).await
}

pub(super) async fn get_subscription_status(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path((user_id, stream_id)): Path<(String, String)>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if !numeric_group_path(&user_id) || !numeric_group_path(&stream_id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let endpoint = Endpoint::SubscriptionStatus(user_id.parse().ok(), stream_id.parse().ok());
    respond(state, peer, uri, headers, None, Some(endpoint)).await
}

pub(super) async fn get_subscribed_channels(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if !numeric_group_path(&id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let endpoint = Endpoint::SubscribedChannels(id.parse().ok());
    respond(state, peer, uri, headers, None, Some(endpoint)).await
}

pub(super) async fn fetch_dev_key(State(state): State<UserReads>, request: Request) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    if headers.contains_key(header::COOKIE) {
        return dev_api_key::django_fallback();
    }
    let Ok(form) = Form::parse(request).await else {
        return dev_api_key::django_fallback();
    };
    let Some(email) = dev_api_key::username(&form) else {
        return dev_api_key::django_fallback();
    };
    let Some(realm) = subdomain(&headers, &state.external_host) else {
        return dev_api_key::django_fallback();
    };
    let policy = state
        .dev_api_key_policy
        .as_ref()
        .expect("Development login configured");
    let sessions = state
        .sessions
        .as_ref()
        .expect("Development login needs sessions");
    if !policy.enabled(sessions) {
        return dev_api_key::django_fallback();
    }
    let Ok(mut writer) = state.database.writer().await else {
        return dev_api_key::django_fallback();
    };
    let Ok(tx) = writer.transaction().await else {
        return dev_api_key::django_fallback();
    };
    let Ok(Some(account)) = policy.lock_account(&tx, &realm, email).await else {
        return dev_api_key::django_fallback();
    };
    let language = Locales::for_request(&headers);
    let unavailable = || {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            [(header::CONTENT_TYPE, "application/json"), (header::CONTENT_LANGUAGE, language)],
            "{\"result\":\"error\",\"msg\":\"Service unavailable\",\"code\":\"SERVICE_UNAVAILABLE\"}\n",
        ).into_response()
    };
    if tx
        .execute(
            "UPDATE zulip.zerver_userprofile SET last_login=clock_timestamp() WHERE id=$1",
            &[&account.id],
        )
        .await
        .is_err()
        || account
            .cache
            .invalidate(&policy.cache_manifest)
            .await
            .is_err()
    {
        return unavailable();
    }
    let Ok(Some(session)) = sessions
        .new_authenticated_session(
            &tx,
            account.id,
            &account.password,
            dev_api_key::BACKEND,
            policy.session_age,
            None,
        )
        .await
    else {
        return unavailable();
    };
    if tx.commit().await.is_err()
        || account
            .cache
            .invalidate(&policy.cache_manifest)
            .await
            .is_err()
    {
        return unavailable();
    }
    let client = client_name(form.value("client"), uri.query(), &headers);
    let client = if client.starts_with("Zulip") {
        client.as_str()
    } else {
        "website"
    };
    let Ok(db) = state.database.client().await else {
        return unavailable();
    };
    if state
        .activity
        .as_ref()
        .expect("Development login needs RabbitMQ")
        .record(&db, account.id, dev_api_key::PATH, client)
        .await
        .is_err()
    {
        return unavailable();
    }

    let key = serde_json::to_string(&account.api_key).expect("API key serializes");
    let email = serde_json::to_string(&account.email).expect("email serializes");
    let extra = ignored_parameters(&form, dev_api_key::FIELDS);
    let mut response = (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CONTENT_LANGUAGE, language),
            (header::VARY, "Cookie, Accept-Language"),
        ],
        format!("{{\"result\":\"success\",\"msg\":\"\",\"api_key\":{key},\"email\":{email},\"user_id\":{}{extra}}}\n", account.id),
    ).into_response();
    for cookie in session.cookies {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    response
}

pub(super) async fn fetch_session_key(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let Some(policy) = state
        .password_api_key_policy
        .as_ref()
        .filter(|policy| policy.enabled())
    else {
        return password_api_key::session_fallback();
    };
    let input = Form::parse_without_uploads(request).await.and_then(|form| {
        if form.value("method").is_some() {
            return Err(FormError::Malformed);
        }
        let password = form
            .post_value("password")
            .ok_or(FormError::Missing("password"))?;
        if password.is_empty() || password.len() > 4096 {
            return Err(FormError::Malformed);
        }
        Ok((password.to_owned(), form))
    });
    let (candidate, form) = match input {
        Ok(input) => input,
        Err(error) if policy.standalone() => {
            return error_response(
                ApiError::Form(error),
                &state.locales,
                Locales::for_request(&headers),
                &headers,
                uri.path(),
                true,
            );
        }
        Err(_) => return password_api_key::session_fallback(),
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::SessionApiKey(&candidate), Ok(form))),
        Some(Endpoint::SessionApiKey),
    )
    .await
}

pub(super) async fn fetch_password_key(
    State(state): State<UserReads>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let policy = state
        .password_api_key_policy
        .as_ref()
        .expect("Password exchange configured");
    let Ok(form) = Form::parse(request).await else {
        return policy.unsupported_request();
    };
    let Some(realm) = subdomain(&headers, &state.external_host) else {
        return policy.unsupported_request();
    };
    let directory = state
        .ldap_directory
        .as_deref()
        .filter(|directory| policy.standalone() && directory.configured_for(&realm));
    let allows_usernames = directory.is_some_and(super::browser_ldap::Directory::allows_usernames);
    let Some((username, password)) = password_api_key::credentials(&form, allows_usernames) else {
        return policy.unsupported_request();
    };
    if !policy.enabled() {
        return policy.unsupported_request();
    }
    let language = Locales::for_request(&headers);
    let unavailable = || {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            [(header::CONTENT_TYPE, "application/json"), (header::CONTENT_LANGUAGE, language)],
            "{\"result\":\"error\",\"msg\":\"Service unavailable\",\"code\":\"SERVICE_UNAVAILABLE\"}\n",
        ).into_response()
    };
    let Ok(db) = state.database.client().await else {
        return if policy.standalone() {
            unavailable()
        } else {
            password_api_key::django_fallback()
        };
    };
    let account = match policy.account(&db, &realm, username).await {
        Ok(Some(account)) => Some(account),
        Ok(None) if policy.standalone() => None,
        Err(_) if policy.standalone() => return unavailable(),
        _ => return password_api_key::django_fallback(),
    };
    let Some(slot) = policy.verification_slot() else {
        return unavailable();
    };
    let limiter = state
        .rate_limiter
        .as_ref()
        .expect("Password exchange requires Redis");
    let quota_username = if policy.standalone() {
        std::borrow::Cow::Owned(username.to_ascii_lowercase())
    } else {
        std::borrow::Cow::Borrowed(username)
    };
    let Ok(limit) = limiter
        .check_password_authentication(&quota_username, policy.rules())
        .await
    else {
        return unavailable();
    };
    if let Some(seconds) = limit.retry_after {
        let mut response = error_response(
            ApiError::RateLimited(seconds),
            &state.locales,
            language,
            &headers,
            uri.path(),
            false,
        );
        limit.set_headers(response.headers_mut());
        response
            .headers_mut()
            .insert(header::CONTENT_LANGUAGE, HeaderValue::from_static(language));
        response.headers_mut().insert(
            header::VARY,
            HeaderValue::from_static("Accept-Language, Cookie"),
        );
        return response;
    }

    let candidate = password.to_owned();
    let hash = account
        .as_ref()
        .map(|account| account.password_hash.as_str())
        .or_else(|| policy.missing_account_hash())
        .expect("Missing accounts are only handled by the standalone policy")
        .to_owned();
    let Ok(valid) = tokio::task::spawn_blocking(move || {
        let _slot = slot;
        password_api_key::verify(&candidate, &hash)
    })
    .await
    else {
        return unavailable();
    };
    let mut fresh_account = if let (true, Some(account)) = (valid, &account) {
        let Ok(fresh) = policy.account(&db, &realm, username).await else {
            return unavailable();
        };
        fresh.filter(|fresh| fresh.id == account.id && fresh.password_hash == account.password_hash)
    } else {
        None
    };
    if fresh_account.is_none()
        && let Some(directory) = directory
    {
        let realm_id = match db
            .query_opt(
                "SELECT id FROM zulip.zerver_realm WHERE string_id=$1 AND NOT deactivated",
                &[&realm],
            )
            .await
        {
            Ok(Some(row)) => match row.try_get(0) {
                Ok(id) => id,
                Err(_) => return unavailable(),
            },
            Ok(None) => return policy.unsupported_request(),
            Err(_) => return unavailable(),
        };
        fresh_account = match directory
            .authenticate_account(&db, Some(&state.database), realm_id, username, password)
            .await
        {
            Ok(Some((mut account, identity))) => {
                if let (Some(cache), Some(profile), Some(activity)) = (
                    state.realm_settings_cache.as_deref(),
                    state.own_profile_rehearsal.as_deref(),
                    state.activity.as_ref(),
                ) && super::native_ldap_emails::synchronize_login(
                    &state.database,
                    realm_id,
                    &mut account,
                    &identity,
                    cache,
                    profile,
                    activity,
                )
                .await
                .is_err()
                {
                    return unavailable();
                }
                Some(account)
            }
            Ok(None) => None,
            Err(_) => return unavailable(),
        };
    }
    let outcome = if fresh_account.is_some() {
        "success"
    } else {
        "failed"
    };
    if let Some(account) = account {
        eprintln!(
            "Password API authentication subdomain={realm};user_id={};outcome={outcome}",
            account.id
        );
    }
    let Some(account) = fresh_account else {
        let msg = state
            .locales
            .gettext(language, "Your username or password is incorrect");
        let body = serde_json::json!({"result":"error","msg":msg,"code":"AUTHENTICATION_FAILED"});
        let mut response = (
            StatusCode::UNAUTHORIZED,
            [
                (header::CONTENT_TYPE, "application/json"),
                (header::CONTENT_LANGUAGE, language),
                (header::VARY, "Accept-Language, Cookie"),
            ],
            format!("{body}\n"),
        )
            .into_response();
        limit.set_headers(response.headers_mut());
        return response;
    };
    if limiter
        .clear_password_authentication(&quota_username)
        .await
        .is_err()
    {
        return unavailable();
    }
    let name = client_name(form.value("client"), uri.query(), &headers);
    let activity = state
        .activity
        .as_ref()
        .expect("Password exchange requires RabbitMQ");
    if activity
        .record(&db, account.id, password_api_key::PATH, &name)
        .await
        .is_err()
    {
        return unavailable();
    }
    let email = serde_json::to_string(&account.email).expect("email serializes");
    let key = serde_json::to_string(&account.api_key).expect("API key serializes");
    let extra = ignored_parameters(&form, password_api_key::FIELDS);
    let mut response = (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CONTENT_LANGUAGE, language),
            (header::VARY, "Accept-Language, Cookie"),
        ],
        format!("{{\"result\":\"success\",\"msg\":\"\",\"api_key\":{key},\"email\":{email},\"user_id\":{}{extra}}}\n", account.id),
    ).into_response();
    limit.set_headers(response.headers_mut());
    response
}

pub(super) async fn fetch_jwt_key(State(state): State<UserReads>, request: Request) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let language = Locales::for_request(&headers);
    let policy = state
        .api_jwt_policy
        .as_ref()
        .expect("JWT API-key exchange configured");
    let Ok(form) = Form::parse(request).await else {
        return policy.reject(api_jwt::Rejection::InvalidRequest, language);
    };
    let (token, include_profile) = match policy.parse(&form) {
        Ok(input) => input,
        Err(rejection) => return policy.reject(rejection, language),
    };
    let Some(realm) = subdomain(&headers, &state.external_host) else {
        return policy.reject(api_jwt::Rejection::InvalidOrganization, language);
    };
    let Ok(db) = state.database.client().await else {
        return policy.reject(api_jwt::Rejection::Unavailable, language);
    };
    let account = match policy.authenticate(&db, &realm, token).await {
        Ok(api_jwt::Authentication::Account(account)) => account,
        Ok(api_jwt::Authentication::Rejected(rejection)) => {
            return policy.reject(rejection, language);
        }
        Err(_) => return policy.reject(api_jwt::Rejection::Unavailable, language),
    };
    let profile = if include_profile {
        let Some(directory) = &state.directory_rehearsal else {
            return policy.reject(api_jwt::Rejection::Unsupported, language);
        };
        let profiles = user_directory::read_directory(
            db.as_ref(),
            DirectorySelection {
                actor: Some(account.id),
                realm: account.realm,
                ids: Some(&[account.id]),
                partial: directory.partial,
                server_public_streams: false,
                include_fields: false,
                client_gravatar: false,
            },
            &directory.presentation,
        )
        .await;
        match profiles {
            Ok(Some(mut profiles)) if profiles.len() == 1 => {
                let profile = profiles.remove(0);
                format!(
                    ",\"user\":{}",
                    serde_json::to_string(&profile).expect("profile serializes")
                )
            }
            Ok(_) => return policy.reject(api_jwt::Rejection::AccountUnavailable, language),
            Err(_) => return policy.reject(api_jwt::Rejection::Unavailable, language),
        }
    } else {
        String::new()
    };
    let name = client_name(form.value("client"), uri.query(), &headers);
    let activity = state
        .activity
        .as_ref()
        .expect("JWT API-key exchange requires RabbitMQ");
    if activity
        .record(&db, account.id, api_jwt::PATH, &name)
        .await
        .is_err()
    {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            [(header::CONTENT_TYPE,"application/json"), (header::CONTENT_LANGUAGE,language)],
            "{\"result\":\"error\",\"msg\":\"Service unavailable\",\"code\":\"SERVICE_UNAVAILABLE\"}\n",
        ).into_response();
    }
    let extra = ignored_parameters(&form, api_jwt::FIELDS);
    let api_key = serde_json::to_string(&account.api_key).expect("API key serializes");
    let email = serde_json::to_string(&account.email).expect("email serializes");
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE,"application/json"), (header::CONTENT_LANGUAGE,language),
            (header::VARY,"Accept-Language, Cookie"), (header::CACHE_CONTROL, "no-store")],
        format!("{{\"result\":\"success\",\"msg\":\"\",\"api_key\":{api_key},\"email\":{email}{profile}{extra}}}\n"),
    ).into_response()
}

pub(super) async fn send_e2ee_test_push(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return push_e2ee_test::django_fallback(browser);
    };
    let Some(input) = push_e2ee_test::Input::from_form(&form) else {
        return push_e2ee_test::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::E2eeTestPush(&input), Ok(form))),
        Some(Endpoint::E2eePushTest),
    )
    .await
}

pub(super) async fn send_test_push(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return push_test::django_fallback(browser);
    };
    let Some(input) = push_test::Input::from_form(&form) else {
        return push_test::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::TestPush(&input), Ok(form))),
        Some(Endpoint::PushTest),
    )
    .await
}

pub(super) async fn mark_onboarding_step(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return onboarding_write::django_fallback(browser);
    };
    let Some(input) = onboarding_write::Input::from_form(&form) else {
        return onboarding_write::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::OnboardingWrite(&input), Ok(form))),
        Some(Endpoint::OnboardingWrite),
    )
    .await
}

pub(super) async fn deactivate_realm(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return realm_deactivate::django_fallback(browser);
    };
    let Some(change) = realm_deactivate::Change::from_form(&form) else {
        return realm_deactivate::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::DeactivateRealm(&change), Ok(form))),
        Some(Endpoint::RealmDeactivate),
    )
    .await
}

pub(super) async fn register_events(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    if (browser && !headers.contains_key(header::COOKIE))
        || (!browser && !headers.contains_key(header::AUTHORIZATION))
    {
        return event_register::django_fallback(browser);
    }
    let Some(form) = scheduled_messages::write_form(request).await else {
        return event_register::django_fallback(browser);
    };
    let user_agent = headers
        .get(header::USER_AGENT)
        .and_then(|value| value.to_str().ok());
    let Some(input) = event_register::Input::from_form(&form, user_agent) else {
        return event_register::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::RegisterEvents(&input), Ok(form))),
        Some(Endpoint::EventRegister),
    )
    .await
}

pub(super) async fn create_oauth_video_call(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let provider = match uri.path().rsplit('/').nth(1) {
        Some("google_meet") => oauth_video_call::Provider::GoogleMeet,
        Some("webex") => oauth_video_call::Provider::Webex,
        Some("zoom") => oauth_video_call::Provider::Zoom,
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let Ok(form) = Form::parse(request).await else {
        return oauth_video_call::django_fallback(browser);
    };
    let Some(input) = oauth_video_call::Input::from_form(provider, &form) else {
        return oauth_video_call::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::OAuthVideoCall(&input), Ok(form))),
        Some(Endpoint::OAuthVideoCall(provider)),
    )
    .await
}

pub(super) async fn create_nextcloud_call(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    create_video_call(state, peer, request, video_call_create::Provider::Nextcloud).await
}

pub(super) async fn create_constructor_groups_call(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    create_video_call(
        state,
        peer,
        request,
        video_call_create::Provider::ConstructorGroups,
    )
    .await
}

async fn create_video_call(
    state: UserReads,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
    provider: video_call_create::Provider,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return video_call_create::django_fallback(browser);
    };
    let Some(input) = video_call_create::Input::from_form(provider, &form) else {
        return video_call_create::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::CreateVideoCall(provider, &input), Ok(form))),
        Some(Endpoint::VideoCallCreate(provider)),
    )
    .await
}

pub(super) async fn get_bigbluebutton_link(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let form = Form::from_query(uri.query());
    if !form
        .as_ref()
        .is_ok_and(|form| bigbluebutton_link::Meeting::from_form(form).is_some())
    {
        return bigbluebutton_link::django_fallback(uri.path().starts_with("/json/"));
    }
    respond(
        state,
        peer,
        uri,
        headers,
        None,
        Some(Endpoint::BigBlueButtonLink),
    )
    .await
}

pub(super) async fn get_channel_email(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if !numeric_group_path(&id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let browser = uri.path().starts_with("/json/");
    let (Ok(channel), Ok(form)) = (id.parse::<i64>(), Form::from_query(uri.query())) else {
        return channel_email::django_fallback(browser);
    };
    let Some(selection) = channel_email::Request::from_query(channel, &form) else {
        return channel_email::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        None,
        Some(Endpoint::ChannelEmail(selection)),
    )
    .await
}

pub(super) async fn get_channel_members(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if !numeric_group_path(&id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let endpoint = Endpoint::ChannelMembers(id.parse().ok());
    respond(state, peer, uri, headers, None, Some(endpoint)).await
}

pub(super) async fn get_channel_list(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    respond(state, peer, uri, headers, None, Some(Endpoint::ChannelList)).await
}

pub(super) async fn get_channel_details(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if !numeric_group_path(&id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let endpoint = Endpoint::ChannelDetails(id.parse().ok());
    respond(state, peer, uri, headers, None, Some(endpoint)).await
}
pub(super) async fn get_export_consents(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    respond(
        state,
        peer,
        uri,
        headers,
        None,
        Some(Endpoint::ExportConsents),
    )
    .await
}

pub(super) async fn get_invitations(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    respond(
        state,
        peer,
        uri,
        headers,
        None,
        Some(Endpoint::InvitationList),
    )
    .await
}

pub(super) async fn get_bot_key(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    if !numeric_group_path(&id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let endpoint = Endpoint::BotKey(id.parse().ok());
    respond(state, peer, uri, headers, None, Some(endpoint)).await
}

pub(super) async fn get_message_history(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    if !numeric_group_path(&id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let allow_empty = Form::from_query(uri.query())
        .ok()
        .and_then(|form| message_history::allow_empty_topic(&form));
    let Some(allow_empty) = allow_empty else {
        return message_history::django_fallback(browser);
    };
    let endpoint = Endpoint::MessageHistory(id.parse().ok(), allow_empty);
    respond(state, peer, uri, headers, None, Some(endpoint)).await
}

pub(super) async fn get_message_page(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    respond(
        state,
        peer,
        uri,
        headers,
        None,
        Some(Endpoint::FetchMessages),
    )
    .await
}

pub(super) async fn get_message_summary(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    uri: Uri,
    headers: HeaderMap,
    method: axum::http::Method,
) -> Response {
    if method == axum::http::Method::HEAD
        && state
            .message_summary
            .as_ref()
            .is_some_and(|policy| policy.uses_native_renderer())
    {
        return (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "GET")]).into_response();
    }
    respond(
        state,
        peer,
        uri,
        headers,
        None,
        Some(Endpoint::MessageSummary),
    )
    .await
}

pub(super) async fn get_message_matches(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    respond(
        state,
        peer,
        uri,
        headers,
        None,
        Some(Endpoint::NarrowMatches),
    )
    .await
}

pub(super) async fn get_self_hosted_billing(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if Form::from_query(uri.query()).is_err() {
        return self_hosted_billing::django_fallback(false);
    }
    respond(
        state,
        peer,
        uri,
        headers,
        None,
        Some(Endpoint::SelfHostedBilling { redirect: false }),
    )
    .await
}

pub(super) async fn get_self_hosted_billing_redirect(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if headers.contains_key(header::AUTHORIZATION) || Form::from_query(uri.query()).is_err() {
        return self_hosted_billing::django_fallback(true);
    }
    respond(
        state,
        peer,
        uri,
        headers,
        None,
        Some(Endpoint::SelfHostedBilling { redirect: true }),
    )
    .await
}

pub(super) async fn get_message(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if !numeric_group_path(&id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let browser = uri.path().starts_with("/json/");
    let Some(selection) = id
        .parse()
        .ok()
        .and_then(|id| ReadMessageSelection::from_query(id, uri.query()))
    else {
        return read_message::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        None,
        Some(Endpoint::ReadMessage(selection)),
    )
    .await
}

pub(super) async fn get_read_receipts(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if !numeric_group_path(&id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let endpoint = Endpoint::ReadReceipts(id.parse().ok());
    respond(state, peer, uri, headers, None, Some(endpoint)).await
}

pub(super) async fn add_alert_words(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    respond_write(state, peer, request, WriteOperation::AddAlertWords).await
}

pub(super) async fn remove_alert_words(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    respond_write(state, peer, request, WriteOperation::RemoveAlertWords).await
}

pub(super) async fn create_saved_snippet(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    respond_write(state, peer, request, WriteOperation::CreateSnippet).await
}

pub(super) async fn create_navigation_view(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    respond_write(state, peer, request, WriteOperation::CreateNavigationView).await
}

pub(super) async fn write_navigation_view_detail(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(fragment): Path<String>,
    request: Request,
) -> Response {
    let write = if request.method() == Method::DELETE {
        WriteOperation::DeleteNavigationView(&fragment)
    } else {
        WriteOperation::EditNavigationView(&fragment)
    };
    respond_write(state, peer, request, write).await
}

pub(super) async fn delete_bot_storage(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    respond_write(state, peer, request, WriteOperation::DeleteBotStorage).await
}

pub(super) async fn update_bot_storage(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    respond_write(state, peer, request, WriteOperation::UpdateBotStorage).await
}

pub(super) async fn create_drafts(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    respond_write(state, peer, request, WriteOperation::CreateDrafts).await
}

pub(super) async fn set_dm_pin(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    respond_write(state, peer, request, WriteOperation::SetDmPin).await
}

pub(super) async fn update_user_topic(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    respond_write(state, peer, request, WriteOperation::UpdateUserTopic).await
}

pub(super) async fn update_muted_topic(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    respond_write(state, peer, request, WriteOperation::UpdateMutedTopic).await
}

pub(super) async fn write_own_user_status(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    write_user_status(state, peer, StatusTarget::Own, request).await
}

pub(super) async fn write_user_status_admin(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    if !numeric_group_path(&id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Ok(id) = id.parse() else {
        return user_status_write::django_fallback(request.uri().path().starts_with("/json/"));
    };
    write_user_status(state, peer, StatusTarget::Admin(id), request).await
}

async fn write_user_status(
    state: UserReads,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    target: StatusTarget,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return user_status_write::django_fallback(browser);
    };
    let Some(input) = StatusWrite::from_form(&form, target, state.user_status_emoji.is_some())
    else {
        return user_status_write::django_fallback(browser);
    };
    let write = WriteOperation::WriteStatus(&input);
    respond(
        state,
        peer,
        uri,
        headers,
        Some((write, Ok(form))),
        Some(Endpoint::UserStatus(None)),
    )
    .await
}

pub(super) async fn create_realm_domain(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    write_realm_domain(state, peer, None, request).await
}

pub(super) async fn write_realm_domain_detail(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(domain): Path<String>,
    request: Request,
) -> Response {
    write_realm_domain(state, peer, Some(domain), request).await
}

async fn write_realm_domain(
    state: UserReads,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    domain: Option<String>,
    request: Request,
) -> Response {
    let (method, uri, headers) = (
        request.method().clone(),
        request.uri().clone(),
        request.headers().clone(),
    );
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return realm_domain_write::django_fallback(browser);
    };
    let change = match domain {
        None => RealmDomainChange::from_post(&form),
        Some(domain) if domain.contains(['\0', '/']) => None,
        Some(domain) if method == Method::DELETE => Some(RealmDomainChange::Remove(domain)),
        Some(domain) => form
            .json_bool(realm_domain_write::ALLOW_SUBDOMAINS)
            .ok()
            .flatten()
            .map(|allowed| RealmDomainChange::Update(domain, allowed)),
    };
    let Some(change) = change else {
        return realm_domain_write::django_fallback(browser);
    };
    let write = WriteOperation::RealmDomain(&change);
    respond(
        state,
        peer,
        uri,
        headers,
        Some((write, Ok(form))),
        Some(Endpoint::RealmDomains),
    )
    .await
}

pub(super) async fn create_realm_playground(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    write_realm_playground(state, peer, None, request).await
}

pub(super) async fn delete_realm_playground(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    if !numeric_group_path(&id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Ok(id) = id.parse() else {
        return realm_playgrounds::django_fallback(request.uri().path().starts_with("/json/"));
    };
    write_realm_playground(state, peer, Some(id), request).await
}

async fn write_realm_playground(
    state: UserReads,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    id: Option<i64>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return realm_playgrounds::django_fallback(browser);
    };
    let input = match id {
        Some(id) => Some(RealmPlaygroundChange::Remove(id)),
        None => RealmPlaygroundChange::from_post(&form),
    };
    let Some(input) = input else {
        return realm_playgrounds::django_fallback(browser);
    };
    let write = WriteOperation::RealmPlayground(&input);
    respond(
        state,
        peer,
        uri,
        headers,
        Some((write, Ok(form))),
        Some(Endpoint::RealmPlaygrounds),
    )
    .await
}

enum LinkifierTarget {
    Create,
    Reorder,
    Detail(i64),
}

pub(super) async fn create_realm_linkifier(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    write_realm_linkifier(state, peer, LinkifierTarget::Create, request).await
}

pub(super) async fn reorder_realm_linkifiers(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    write_realm_linkifier(state, peer, LinkifierTarget::Reorder, request).await
}

pub(super) async fn write_realm_linkifier_detail(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    if !numeric_group_path(&id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Ok(id) = id.parse() else {
        return realm_linkifier_write::django_fallback(request.uri().path().starts_with("/json/"));
    };
    write_realm_linkifier(state, peer, LinkifierTarget::Detail(id), request).await
}

async fn write_realm_linkifier(
    state: UserReads,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    target: LinkifierTarget,
    request: Request,
) -> Response {
    let (method, uri, headers) = (
        request.method().clone(),
        request.uri().clone(),
        request.headers().clone(),
    );
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return realm_linkifier_write::django_fallback(browser);
    };
    let input = match target {
        LinkifierTarget::Create if form.post_value("method").is_some() => None,
        LinkifierTarget::Create => {
            realm_linkifier_write::Fields::from_form(&form).map(RealmLinkifierChange::Add)
        }
        LinkifierTarget::Reorder => RealmLinkifierChange::reorder(&form),
        LinkifierTarget::Detail(id) if method == Method::DELETE => {
            Some(RealmLinkifierChange::Remove(id))
        }
        LinkifierTarget::Detail(id) => realm_linkifier_write::Fields::from_form(&form)
            .map(|fields| RealmLinkifierChange::Update(id, fields)),
    };
    let Some(input) = input else {
        return realm_linkifier_write::django_fallback(browser);
    };
    let write = WriteOperation::RealmLinkifier(&input);
    respond(
        state,
        peer,
        uri,
        headers,
        Some((write, Ok(form))),
        Some(Endpoint::Linkifiers),
    )
    .await
}

enum FolderTarget {
    Create,
    Reorder,
    Update(i64),
}

pub(super) async fn create_channel_folder(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    write_channel_folder(state, peer, FolderTarget::Create, request).await
}

pub(super) async fn reorder_channel_folders(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    write_channel_folder(state, peer, FolderTarget::Reorder, request).await
}

pub(super) async fn update_channel_folder(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    if !numeric_group_path(&id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Ok(id) = id.parse() else {
        return channel_folder_write::django_fallback(request.uri().path().starts_with("/json/"));
    };
    write_channel_folder(state, peer, FolderTarget::Update(id), request).await
}

async fn write_channel_folder(
    state: UserReads,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    target: FolderTarget,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return channel_folder_write::django_fallback(browser);
    };
    let change = match target {
        FolderTarget::Create => ChannelFolderChange::from_post(&form),
        FolderTarget::Reorder => ChannelFolderChange::reorder(&form),
        FolderTarget::Update(id) => ChannelFolderChange::update(id, &form),
    };
    let Some(change) = change else {
        return channel_folder_write::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::ChannelFolder(&change), Ok(form))),
        Some(Endpoint::ChannelFolders),
    )
    .await
}

enum ProfileFieldTarget {
    Create,
    Reorder,
    Detail(i64),
}

pub(super) async fn create_profile_field(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    write_profile_field(state, peer, ProfileFieldTarget::Create, request).await
}

pub(super) async fn reorder_profile_fields(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    write_profile_field(state, peer, ProfileFieldTarget::Reorder, request).await
}

pub(super) async fn write_profile_field_detail(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    if !numeric_group_path(&id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Ok(id) = id.parse() else {
        return profile_field_write::django_fallback(request.uri().path().starts_with("/json/"));
    };
    write_profile_field(state, peer, ProfileFieldTarget::Detail(id), request).await
}

async fn write_profile_field(
    state: UserReads,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    target: ProfileFieldTarget,
    request: Request,
) -> Response {
    let deleting = request.method() == Method::DELETE;
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return profile_field_write::django_fallback(browser);
    };
    let change = match target {
        ProfileFieldTarget::Create => ProfileFieldChange::from_post(&form),
        ProfileFieldTarget::Reorder => ProfileFieldChange::reorder(&form),
        ProfileFieldTarget::Detail(id) if deleting => Some(ProfileFieldChange::Remove(id)),
        ProfileFieldTarget::Detail(id) => profile_field_write::Fields::from_form(&form)
            .map(|fields| ProfileFieldChange::Update(id, fields)),
    };
    let Some(change) = change else {
        return profile_field_write::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::ProfileField(&change), Ok(form))),
        Some(Endpoint::CustomProfileFields),
    )
    .await
}

async fn prepare_realm_setting<'a>(
    write: WriteOperation<'_>,
    transaction: tokio_postgres::Transaction<'a>,
    actor: i32,
    realm: i32,
) -> Result<Option<RealmWrite<'a>>, ApiError> {
    Ok(match write {
        WriteOperation::RealmDomain(input) => input.prepare(transaction, actor, realm).await?,
        WriteOperation::RealmPlayground(input) => input.prepare(transaction, actor, realm).await?,
        WriteOperation::RealmLinkifier(input) => input.prepare(transaction, actor, realm).await?,
        WriteOperation::ChannelFolder(input) => input.prepare(transaction, actor, realm).await?,
        WriteOperation::ProfileField(input) => input.prepare(transaction, actor, realm).await?,
        _ => unreachable!("only realm settings use a realm write transaction"),
    })
}

struct RealmWriteReply {
    data: String,
    processed: Option<Vec<&'static str>>,
    event: Option<serde_json::Value>,
    recipients: Vec<i32>,
}

async fn apply_realm_setting(
    write: WriteOperation<'_>,
    prepared: &RealmWrite<'_>,
    form: &Form,
) -> Result<RealmWriteReply, ApiError> {
    match write {
        WriteOperation::ProfileField(input) => {
            use profile_field_write::Rejection;
            let id = input.apply(prepared).await?.map_err(|error| match error {
                Rejection::AdministratorRequired => ApiError::AdministratorRequired,
                Rejection::Missing(id) => ApiError::MissingProfileField(id),
                Rejection::Duplicate => {
                    ApiError::RealmSettingError("A field with that label already exists.")
                }
                Rejection::InvalidOrder => ApiError::RealmSettingError("Invalid order mapping."),
                Rejection::SummaryLimit => ApiError::RealmSettingError(
                    "Only 2 custom profile fields can be displayed in the profile summary.",
                ),
                Rejection::UnsupportedSummary => ApiError::RealmSettingError(
                    "Field type not supported for display in profile summary.",
                ),
                Rejection::UnsupportedMatching => ApiError::RealmSettingError(
                    "Field type not supported for use for user matching.",
                ),
            })?;
            let mut processed = match input {
                ProfileFieldChange::Add(..) => {
                    let mut fields = profile_field_write::EDIT_FIELDS.to_vec();
                    fields.push("field_type");
                    Some(fields)
                }
                ProfileFieldChange::Update(..) => Some(profile_field_write::EDIT_FIELDS.to_vec()),
                ProfileFieldChange::Reorder(_) => Some(vec![profile_field_write::ORDER]),
                ProfileFieldChange::Remove(_) => None,
            };
            if let Some(fields) = &mut processed
                && (write.is_post() || form.has_query_client())
            {
                fields.push("client");
            }
            let rows = custom_profile_fields::list(&prepared.transaction, prepared.realm).await?;
            let event = serde_json::json!({"type": "custom_profile_fields", "fields": rows});
            let data = id.map_or_else(String::new, |id| format!(",\"id\":{id}"));
            Ok(RealmWriteReply {
                data,
                processed,
                event: Some(event),
                recipients: prepared.recipients().await?,
            })
        }
        WriteOperation::ChannelFolder(input) => {
            use channel_folder_write::Rejection;
            let result = input.apply(prepared).await?.map_err(|error| match error {
                Rejection::AdministratorRequired => ApiError::AdministratorRequired,
                Rejection::Missing => ApiError::RealmSettingError("Invalid channel folder ID"),
                Rejection::Duplicate => {
                    ApiError::RealmSettingError("Channel folder name already in use")
                }
                Rejection::InUse => ApiError::RealmSettingError(
                    "You need to remove all the channels from this folder to archive it.",
                ),
                Rejection::InvalidOrder => ApiError::RealmSettingError("Invalid order mapping."),
            })?;
            let mut processed = match input {
                ChannelFolderChange::Add { .. } => vec!["name", "description"],
                ChannelFolderChange::Reorder(_) => vec![channel_folder_write::ORDER],
                ChannelFolderChange::Update(..) => channel_folder_write::DETAIL_FIELDS.to_vec(),
            };
            if write.is_post() || form.has_query_client() {
                processed.push("client");
            }
            let recipients = if result.event.is_some() {
                prepared.recipients().await?
            } else {
                Vec::new()
            };
            let data = result
                .id
                .map_or_else(String::new, |id| format!(",\"channel_folder_id\":{id}"));
            Ok(RealmWriteReply {
                data,
                processed: Some(processed),
                event: result.event,
                recipients,
            })
        }
        WriteOperation::RealmDomain(input) => {
            let (id, event, recipients) = match input.apply(prepared).await? {
                realm_domain_write::Outcome::OwnerRequired => {
                    return Err(ApiError::RealmOwnerRequired);
                }
                realm_domain_write::Outcome::Duplicate => {
                    return Err(ApiError::RealmDomainDuplicate(input.domain().to_owned()));
                }
                realm_domain_write::Outcome::Missing => {
                    return Err(ApiError::RealmDomainMissing(input.domain().to_owned()));
                }
                realm_domain_write::Outcome::Changed {
                    id,
                    event,
                    recipients,
                } => (id, event, recipients),
            };
            let mut processed = Vec::new();
            if matches!(input, RealmDomainChange::Add(..)) {
                processed.push("domain");
            }
            if !matches!(input, RealmDomainChange::Remove(_)) {
                processed.push(realm_domain_write::ALLOW_SUBDOMAINS);
            }
            if write.is_post() || form.has_query_client() {
                processed.push("client");
            }
            let data = id.map_or_else(String::new, |id| {
                format!(
                    ",\"new_domain\":{}",
                    serde_json::json!([id, input.domain()])
                )
            });
            Ok(RealmWriteReply {
                data,
                processed: Some(processed),
                event: Some(event),
                recipients,
            })
        }
        WriteOperation::RealmPlayground(input) => {
            let (id, event, recipients) = match input.apply(prepared).await? {
                realm_playgrounds::Outcome::AdministratorRequired => {
                    return Err(ApiError::AdministratorRequired);
                }
                realm_playgrounds::Outcome::Duplicate => {
                    return Err(ApiError::RealmPlaygroundDuplicate);
                }
                realm_playgrounds::Outcome::Missing => {
                    return Err(ApiError::BadRequest("Invalid playground"));
                }
                realm_playgrounds::Outcome::Changed {
                    id,
                    event,
                    recipients,
                } => (id, event, recipients),
            };
            let processed = if write.is_post() {
                realm_playgrounds::ADD_FIELDS.to_vec()
            } else if form.has_query_client() {
                vec!["client"]
            } else {
                Vec::new()
            };
            let data = id.map_or_else(String::new, |id| format!(",\"id\":{id}"));
            Ok(RealmWriteReply {
                data,
                processed: Some(processed),
                event: Some(event),
                recipients,
            })
        }
        WriteOperation::RealmLinkifier(input) => {
            let processed = match input {
                RealmLinkifierChange::Add(_) => Some(vec!["pattern", "url_template", "client"]),
                RealmLinkifierChange::Update(..) => Some(if form.has_query_client() {
                    vec!["pattern", "url_template", "client"]
                } else {
                    vec!["pattern", "url_template"]
                }),
                RealmLinkifierChange::Remove(_) => None,
                RealmLinkifierChange::Reorder(_) => Some(if form.has_query_client() {
                    vec![realm_linkifier_write::ORDER, "client"]
                } else {
                    vec![realm_linkifier_write::ORDER]
                }),
            };
            let (id, event, recipients) = match input.apply(prepared).await? {
                realm_linkifier_write::Outcome::AdministratorRequired => {
                    return Err(ApiError::AdministratorRequired);
                }
                realm_linkifier_write::Outcome::DuplicatePattern => {
                    return Err(ApiError::LinkifierDuplicatePattern);
                }
                realm_linkifier_write::Outcome::Missing => {
                    return Err(ApiError::BadRequest("Linkifier not found."));
                }
                realm_linkifier_write::Outcome::DuplicateOrderIds => {
                    return Err(ApiError::BadRequest(
                        "The ordered list must not contain duplicated linkifiers",
                    ));
                }
                realm_linkifier_write::Outcome::InvalidOrderIds => {
                    return Err(ApiError::BadRequest(
                        "The ordered list must enumerate all existing linkifiers exactly once",
                    ));
                }
                realm_linkifier_write::Outcome::Unchanged => (None, None, Vec::new()),
                realm_linkifier_write::Outcome::Changed {
                    id,
                    event,
                    recipients,
                } => (id, Some(event), recipients),
            };
            let data = id.map_or_else(String::new, |id| format!(",\"id\":{id}"));
            Ok(RealmWriteReply {
                data,
                processed,
                event,
                recipients,
            })
        }
        _ => unreachable!("only realm settings use a realm write transaction"),
    }
}

pub(super) async fn edit_draft(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    if !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return StatusCode::NOT_FOUND.into_response();
    }
    respond_write(
        state,
        peer,
        request,
        WriteOperation::EditDraft(id.parse().ok()),
    )
    .await
}

pub(super) async fn delete_draft(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return StatusCode::NOT_FOUND.into_response();
    }
    respond_write(
        state,
        peer,
        request,
        WriteOperation::DeleteDraft(id.parse().ok()),
    )
    .await
}

pub(super) async fn delete_scheduled_job(
    State(state): State<UserReads>,
    Extension(kind): Extension<JobKind>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return StatusCode::NOT_FOUND.into_response();
    }
    respond_write(
        state,
        peer,
        request,
        WriteOperation::DeleteScheduledJob(kind, id.parse().ok()),
    )
    .await
}

pub(super) async fn update_presence(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Some(form) = presence_write::form(request).await else {
        return presence_write::django_fallback(browser);
    };
    let Some(update) = PresenceUpdate::from_form(&form) else {
        return presence_write::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::UpdatePresence(update), Ok(form))),
        Some(Endpoint::PresencePing),
    )
    .await
}

pub(super) async fn write_profile_data(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    let removing = request.method() == Method::DELETE;
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return profile_data_write::django_fallback(browser);
    };
    let Some(change) = ProfileDataChange::from_form(&form, removing) else {
        return profile_data_write::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::ProfileData(&change), Ok(form))),
        Some(Endpoint::ProfileData),
    )
    .await
}

pub(super) async fn write_typing(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    typing_from_request(state, peer, request, None).await
}

pub(super) async fn get_thumbnail_status(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    respond(
        state,
        peer,
        uri,
        headers,
        None,
        Some(Endpoint::ThumbnailStatus),
    )
    .await
}

pub(super) async fn get_attachment_url(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let browser = uri.path().starts_with("/json/");
    if Form::from_query(uri.query()).map_or(true, |form| form.value("api_key").is_some()) {
        return attachment_url::django_fallback(browser);
    }
    respond(
        state,
        peer,
        uri,
        headers,
        None,
        Some(Endpoint::AttachmentUrl),
    )
    .await
}

pub(super) async fn write_channel_mutation(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let deleting = request.method() == Method::DELETE;
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let icon = uri.path().ends_with("/icon");
    let Ok(form) = Form::parse(request).await else {
        return channel_mutation_write::django_fallback(browser, icon);
    };
    let Some(change) = id
        .parse()
        .ok()
        .and_then(|id| ChannelMutationChange::from_form(id, &form, deleting, icon))
    else {
        return channel_mutation_write::django_fallback(browser, icon);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::WriteChannelMutation(&change), Ok(form))),
        Some(Endpoint::ChannelMutationWrite(icon)),
    )
    .await
}

pub(super) async fn update_user_name(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(target): Path<String>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let (Some(target), Ok(form)) = (
        user_name_write::Target::from_path(target),
        Form::parse(request).await,
    ) else {
        return user_name_write::django_fallback(browser);
    };
    let Some(change) = UserNameChange::from_form(&form, target) else {
        return user_name_write::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::WriteUserName(&change), Ok(form))),
        Some(Endpoint::UserNameWrite),
    )
    .await
}

pub(super) async fn upload_realm_emoji(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(name): Path<String>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let config = state
        .realm_emoji_upload
        .as_ref()
        .expect("emoji uploads configured");
    let Some((data, form)) = local_images::read_png(request, config.max_file_bytes, &[]).await
    else {
        return realm_emoji_upload::django_fallback(browser);
    };
    let Some(input) = realm_emoji_upload::Input::new(&name, data) else {
        return realm_emoji_upload::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::UploadEmoji(&input), Ok(form))),
        Some(Endpoint::RealmEmojiUpload),
    )
    .await
}

pub(super) async fn upload_channel_icon(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let config = state
        .channel_icon_upload
        .as_ref()
        .expect("channel icon uploads configured");
    let (Ok(id), Some((data, form))) = (
        id.parse(),
        local_images::read_image(request, config.max_file_bytes, &[], config.allow_jpeg).await,
    ) else {
        return channel_mutation_write::upload_fallback(browser);
    };
    let change = ChannelMutationChange::UploadIcon { id, data };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::WriteChannelMutation(&change), Ok(form))),
        Some(Endpoint::ChannelIconUpload),
    )
    .await
}

pub(super) async fn upload_avatar(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let config = state
        .avatar_upload
        .as_ref()
        .expect("avatar uploads configured");
    let Some((input, form)) = avatar_upload::Input::from_multipart(request, config).await else {
        return avatar_upload::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::UploadAvatar(&input), Ok(form))),
        Some(Endpoint::AvatarUpload),
    )
    .await
}

pub(super) async fn reset_avatar(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return avatar_reset::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::ResetAvatar, Ok(form))),
        Some(Endpoint::AvatarReset),
    )
    .await
}

pub(super) async fn update_bot_settings(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    if headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("multipart/form-data"))
    {
        return bot_settings_write::django_fallback(browser);
    }
    let (Ok(id), Ok(form)) = (id.parse(), Form::parse(request).await) else {
        return bot_settings_write::django_fallback(browser);
    };
    let Some(change) = BotSettingsChange::from_form(id, &form) else {
        return bot_settings_write::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::WriteBotSettings(&change), Ok(form))),
        Some(Endpoint::BotSettingsWrite),
    )
    .await
}

pub(super) async fn update_realm_settings(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return realm_settings_write::django_fallback(browser);
    };
    let Some(change) = RealmSettingsChange::from_form(&form, state.native_events.is_some()) else {
        return realm_settings_write::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::WriteRealmSettings(&change), Ok(form))),
        Some(Endpoint::RealmSettingsWrite),
    )
    .await
}

pub(super) async fn upload_realm_asset(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let icon = uri.path().ends_with("/icon");
    let config = state
        .realm_asset_upload
        .as_ref()
        .expect("realm image uploads configured");
    let Some((data, form)) = local_images::read_image(
        request,
        config.max_bytes(icon),
        &["night"],
        config.allow_jpeg,
    )
    .await
    else {
        return realm_asset_upload::django_fallback(browser);
    };
    let Some(change) = RealmAssetChange::upload(&form, icon, data) else {
        return realm_asset_upload::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::WriteRealmAsset(&change), Ok(form))),
        Some(Endpoint::RealmAssetUpload),
    )
    .await
}

pub(super) async fn delete_realm_asset(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return realm_asset_write::django_fallback(browser);
    };
    let Some(change) = RealmAssetChange::from_form(&form, uri.path().ends_with("/icon")) else {
        return realm_asset_write::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::WriteRealmAsset(&change), Ok(form))),
        Some(Endpoint::RealmAssetWrite),
    )
    .await
}

pub(super) async fn upload_attachment(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let config = state
        .attachment_upload
        .as_ref()
        .expect("attachment upload is configured");
    let Some(input) = AttachmentUpload::from_multipart(request, config.max_file_bytes).await else {
        return attachment_upload::django_fallback(browser);
    };
    let form = Form::from_query(uri.query());
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::UploadAttachment(&input), form)),
        Some(Endpoint::AttachmentUpload),
    )
    .await
}

pub(super) async fn delete_attachment(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let (Ok(id), Ok(form)) = (id.parse(), Form::parse(request).await) else {
        return attachment_delete::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::DeleteAttachment(id), Ok(form))),
        Some(Endpoint::AttachmentDelete),
    )
    .await
}

pub(super) async fn delete_realm_export(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let (Ok(id), Ok(form)) = (id.parse(), Form::parse(request).await) else {
        return realm_export_delete::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::DeleteRealmExport(id), Ok(form))),
        Some(Endpoint::RealmExportDelete),
    )
    .await
}

pub(super) async fn request_realm_export(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return realm_exports::django_fallback(browser);
    };
    let Some(change) = RealmExportChange::from_form(&form) else {
        return realm_exports::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::WriteRealmExport(&change), Ok(form))),
        Some(Endpoint::RealmExportWrite),
    )
    .await
}

pub(super) async fn write_channel_create(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return channel_create_write::django_fallback(browser);
    };
    let Some(change) = ChannelCreateChange::from_form(&form) else {
        return channel_create_write::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::WriteChannelCreate(&change), Ok(form))),
        Some(Endpoint::ChannelCreateWrite),
    )
    .await
}

pub(super) async fn write_group_create(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return group_create_write::django_fallback(browser);
    };
    let Some(change) = GroupCreateChange::from_form(&form) else {
        return group_create_write::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::WriteGroupCreate(&change), Ok(form))),
        Some(Endpoint::GroupCreateWrite),
    )
    .await
}

pub(super) async fn write_group_deactivate(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return group_deactivate_write::django_fallback(browser);
    };
    if !numeric_group_path(&id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Ok(group) = id.parse() else {
        return group_deactivate_write::django_fallback(browser);
    };
    if form.value("method").is_some() {
        return group_deactivate_write::django_fallback(browser);
    }
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::WriteGroupDeactivate(group), Ok(form))),
        Some(Endpoint::GroupDeactivateWrite),
    )
    .await
}

pub(super) async fn write_group_subgroups(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return group_subgroups_write::django_fallback(browser);
    };
    if !numeric_group_path(&id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Ok(group) = id.parse() else {
        return group_subgroups_write::django_fallback(browser);
    };
    let Some(change) = GroupSubgroupsChange::from_form(group, &form) else {
        return group_subgroups_write::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::WriteGroupSubgroups(&change), Ok(form))),
        Some(Endpoint::GroupSubgroupsWrite),
    )
    .await
}

pub(super) async fn write_own_api_key(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    write_api_key(state, peer, ApiKeyTarget::Own, request).await
}

pub(super) async fn write_bot_api_key(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    if !numeric_group_path(&id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let id = id.parse().ok();
    if id.is_none() && state.native_events.is_none() {
        return api_key_write::django_fallback(request.uri().path().starts_with("/json/"));
    }
    write_api_key(state, peer, ApiKeyTarget::Bot(id), request).await
}

async fn write_api_key(
    state: UserReads,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    target: ApiKeyTarget,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let endpoint = Endpoint::ApiKeyWrite(target);
    let parse = match Form::parse(request).await {
        Ok(form) if form.value("method").is_none() => Ok(form),
        Ok(_) => Err(ApiError::UnsupportedMethodOverride(endpoint)),
        Err(error) => Err(ApiError::Form(error)),
    };
    let form = match parse {
        Ok(form) => form,
        Err(error) if state.native_events.is_some() => {
            return error_response(
                error,
                &state.locales,
                Locales::for_request(&headers),
                &headers,
                uri.path(),
                browser,
            );
        }
        Err(_) => return api_key_write::django_fallback(browser),
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::WriteApiKey(target), Ok(form))),
        Some(endpoint),
    )
    .await
}

pub(super) async fn write_group_membership(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    if !numeric_group_path(&id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let (Ok(id), Ok(form)) = (id.parse(), Form::parse(request).await) else {
        return group_membership_write::django_fallback(browser);
    };
    let Some(change) = GroupMembershipChange::from_form(id, &form) else {
        return group_membership_write::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::WriteGroupMembership(&change), Ok(form))),
        Some(Endpoint::GroupMembershipWrite),
    )
    .await
}

pub(super) async fn write_group_metadata(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    if !numeric_group_path(&id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let (Ok(id), Ok(form)) = (id.parse(), Form::parse(request).await) else {
        return group_metadata_write::django_fallback(browser);
    };
    let Some(change) = GroupMetadataChange::from_form(id, &form) else {
        return group_metadata_write::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::WriteGroupMetadata(&change), Ok(form))),
        Some(Endpoint::GroupMetadataWrite),
    )
    .await
}

pub(super) async fn write_push_registration(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return push_registration_write::django_fallback(browser);
    };
    let Some(change) = PushRegistrationChange::from_form(&form) else {
        return push_registration_write::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::WritePushRegistration(&change), Ok(form))),
        Some(Endpoint::PushRegistrationWrite),
    )
    .await
}

pub(super) async fn write_push_token(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    let (uri, headers, method) = (
        request.uri().clone(),
        request.headers().clone(),
        request.method().clone(),
    );
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return push_token_write::django_fallback(browser);
    };
    let Some(change) = PushTokenChange::from_form(uri.path(), &method, &form) else {
        return push_token_write::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::WritePushToken(&change), Ok(form))),
        Some(Endpoint::PushTokenWrite),
    )
    .await
}

pub(super) async fn write_device(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return device_write::django_fallback(browser);
    };
    let Some(change) = DeviceChange::from_form(uri.path(), &form) else {
        return device_write::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::WriteDevice(change), Ok(form))),
        Some(Endpoint::DeviceWrite),
    )
    .await
}

pub(super) async fn write_realm_user_defaults(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return realm_user_defaults_write::django_fallback(browser);
    };
    let Some(change) = RealmUserDefaultsChange::from_form(&form) else {
        return realm_user_defaults_write::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::RealmUserDefaults(&change), Ok(form))),
        Some(Endpoint::RealmUserDefaults),
    )
    .await
}

pub(super) async fn zcommand(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return user_settings_write::command_fallback(browser);
    };
    if form
        .post_value("method")
        .is_some_and(|method| method != "POST")
    {
        return user_settings_write::command_fallback(browser);
    }
    let Some(command) = user_settings_write::Command::from_form(&form) else {
        return user_settings_write::command_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::ZCommand(&command), Ok(form))),
        Some(Endpoint::ZCommand),
    )
    .await
}

pub(super) async fn write_user_settings(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    user_settings_from_request(state, peer, request, UserSettingsTarget::General).await
}

pub(super) async fn write_web_display_preferences(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    user_settings_from_request(state, peer, request, UserSettingsTarget::Display).await
}

pub(super) async fn write_web_ui_version(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    user_settings_from_request(state, peer, request, UserSettingsTarget::Version).await
}

async fn user_settings_from_request(
    state: UserReads,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
    target: UserSettingsTarget,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return user_settings_write::django_fallback(browser);
    };
    let support_passwords = state
        .password_api_key_policy
        .as_ref()
        .is_some_and(|policy| policy.standalone() && policy.enabled());
    let Some(change) = UserSettingsChange::from_form(
        &form,
        target,
        state.default_language_choices.is_some(),
        support_passwords,
    ) else {
        return user_settings_write::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::UserSettings(&change), Ok(form))),
        Some(Endpoint::UserSettings),
    )
    .await
}

pub(super) async fn write_message_narrow_flags(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return message_flag_write::django_fallback(browser);
    };
    let Some(change) = MessageFlagChange::from_messages(
        &form,
        Vec::new(),
        state.message_read_mobile_shards.is_some(),
        state.channel_topics_lowercase.is_some(),
    ) else {
        return message_flag_write::django_fallback(browser);
    };
    let Some(selection) = message_fetch_read::FlagSelection::from_form(&form) else {
        return message_flag_write::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((
            WriteOperation::WriteMessageNarrowFlags(&change, &selection),
            Ok(form),
        )),
        Some(Endpoint::MessageFlagsNarrow),
    )
    .await
}

pub(super) async fn write_message_flags(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return message_flag_write::django_fallback(browser);
    };
    let Some(change) = MessageFlagChange::from_form(
        &form,
        state.message_read_mobile_shards.is_some(),
        state.channel_topics_lowercase.is_some(),
    ) else {
        return message_flag_write::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::WriteMessageFlags(&change), Ok(form))),
        Some(Endpoint::MessageFlags),
    )
    .await
}

pub(super) async fn mark_channel_read(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    mark_channel_read_from_request(state, peer, request, false).await
}

pub(super) async fn mark_all_read(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return message_read_write::django_fallback(browser);
    };
    if form.post_value("method").is_some() {
        return message_read_write::django_fallback(browser);
    }
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::MarkAllRead, Ok(form))),
        Some(Endpoint::MarkChannelRead),
    )
    .await
}

pub(super) async fn mark_topic_read(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    mark_channel_read_from_request(state, peer, request, true).await
}

async fn mark_channel_read_from_request(
    state: UserReads,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
    topic: bool,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return message_read_write::django_fallback(browser);
    };
    let Some(selection) = ChannelReadSelection::from_form(&form, topic) else {
        return message_read_write::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::MarkChannelRead(&selection), Ok(form))),
        Some(Endpoint::MarkChannelRead),
    )
    .await
}

pub(super) async fn add_own_subscription(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    own_subscription(state, peer, request, true).await
}

pub(super) async fn remove_own_subscription(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    own_subscription(state, peer, request, false).await
}

async fn own_subscription(
    state: UserReads,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
    join: bool,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return own_subscription_write::django_fallback(browser);
    };
    let Some(change) = OwnSubscriptionChange::from_form(&form, join) else {
        return own_subscription_write::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::WriteOwnSubscription(&change), Ok(form))),
        Some(Endpoint::OwnSubscriptionWrite(join)),
    )
    .await
}

pub(super) async fn write_subscriptions(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    subscription_write_from_request(state, peer, request, None).await
}

pub(super) async fn write_subscription_detail(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    if !numeric_group_path(&id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Ok(id) = id.parse() else {
        return subscription_write::django_fallback(request.uri().path().starts_with("/json/"));
    };
    subscription_write_from_request(state, peer, request, Some(id)).await
}

async fn subscription_write_from_request(
    state: UserReads,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
    id: Option<i64>,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return subscription_write::django_fallback(browser);
    };
    let Some(changes) = SubscriptionChange::from_form(&form, id) else {
        return subscription_write::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((
            WriteOperation::WriteSubscriptions {
                bulk: id.is_none(),
                changes: &changes,
            },
            Ok(form),
        )),
        Some(Endpoint::SubscriptionSettings),
    )
    .await
}

pub(super) async fn write_message_reaction(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let Some(message) = id.parse().ok().filter(|_| numeric_group_path(&id)) else {
        return message_interaction_write::django_fallback(
            request.uri().path().starts_with("/json/"),
        );
    };
    let add = request.method() == axum::http::Method::POST;
    write_interaction_response(
        state,
        peer,
        request,
        InteractionTarget::Reaction { message, add },
    )
    .await
}

pub(super) async fn write_submessage(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    write_interaction_response(state, peer, request, InteractionTarget::Submessage).await
}

async fn write_interaction_response(
    state: UserReads,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
    target: InteractionTarget,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return message_interaction_write::django_fallback(browser);
    };
    let Some(change) = MessageInteraction::from_form(&form, target) else {
        return message_interaction_write::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::WriteMessageInteraction(&change), Ok(form))),
        Some(Endpoint::MessageInteraction),
    )
    .await
}

pub(super) async fn write_default_channels(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    let add = request.method() == axum::http::Method::POST;
    write_default_channels_response(state, peer, request, DefaultChannelTarget::Default(add)).await
}

pub(super) async fn create_default_channel_group(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    write_default_channels_response(state, peer, request, DefaultChannelTarget::Create).await
}

pub(super) async fn write_default_channel_group(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let Some(id) = id.parse().ok().filter(|_| numeric_group_path(&id)) else {
        return default_channels_write::django_fallback(request.uri().path().starts_with("/json/"));
    };
    let target = if request.method() == axum::http::Method::DELETE {
        DefaultChannelTarget::Delete(id)
    } else {
        DefaultChannelTarget::Info(id)
    };
    write_default_channels_response(state, peer, request, target).await
}

pub(super) async fn edit_default_channel_group_members(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let Some(id) = id.parse().ok().filter(|_| numeric_group_path(&id)) else {
        return default_channels_write::django_fallback(request.uri().path().starts_with("/json/"));
    };
    write_default_channels_response(state, peer, request, DefaultChannelTarget::Members(id)).await
}

async fn write_default_channels_response(
    state: UserReads,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
    target: DefaultChannelTarget,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return default_channels_write::django_fallback(browser);
    };
    let Some(change) = DefaultChannelChange::from_form(&form, target) else {
        return default_channels_write::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::WriteDefaultChannels(&change), Ok(form))),
        Some(Endpoint::DefaultChannels),
    )
    .await
}

pub(super) async fn write_muted_user(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let mute = request.method() == axum::http::Method::POST;
    let Some(target) = id.parse().ok().filter(|_| numeric_group_path(&id)) else {
        return muted_user_write::django_fallback(browser);
    };
    let Ok(form) = Form::parse(request).await else {
        return muted_user_write::django_fallback(browser);
    };
    if form.post_value("method").is_some() {
        return muted_user_write::django_fallback(browser);
    }
    respond(
        state,
        peer,
        uri,
        headers,
        Some((
            WriteOperation::WriteMutedUser(MutedUserChange { target, mute }),
            Ok(form),
        )),
        Some(Endpoint::MutedUsers),
    )
    .await
}

pub(super) async fn deactivate_realm_emoji(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(name): Path<String>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    if name.contains(['\0', '/']) {
        return realm_emoji_write::django_fallback(browser);
    }
    let Ok(form) = Form::parse(request).await else {
        return realm_emoji_write::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::DeactivateEmoji(&name), Ok(form))),
        Some(Endpoint::RealmEmoji),
    )
    .await
}

pub(super) async fn revoke_email_invitation(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    revoke_invitation(state, peer, &id, InviteKind::Email, request).await
}

pub(super) async fn deactivate_own_account(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    deactivate_account(state, peer, DeactivationTarget::Own, request).await
}

pub(super) async fn deactivate_user_account(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let Ok(id) = id.parse() else {
        return user_deactivate::django_fallback(
            request.uri().path().starts_with("/json/"),
            DeactivationTarget::User(0),
        );
    };
    deactivate_account(state, peer, DeactivationTarget::User(id), request).await
}

pub(super) async fn deactivate_bot_account(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let Ok(id) = id.parse() else {
        return user_deactivate::django_fallback(
            request.uri().path().starts_with("/json/"),
            DeactivationTarget::Bot(0),
        );
    };
    deactivate_account(state, peer, DeactivationTarget::Bot(id), request).await
}

async fn deactivate_account(
    state: UserReads,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    target: DeactivationTarget,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return user_deactivate::django_fallback(browser, target);
    };
    if !form.ignored_parameters(&["client"]).is_empty() {
        return user_deactivate::django_fallback(browser, target);
    }
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::DeactivateUser(target), Ok(form))),
        Some(Endpoint::UserDeactivation(target)),
    )
    .await
}

pub(super) async fn reactivate_user(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let (Ok(id), Ok(form)) = (id.parse(), Form::parse(request).await) else {
        return user_reactivate::django_fallback(browser);
    };
    if form.value("method").is_some() {
        return user_reactivate::django_fallback(browser);
    }
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::ReactivateUser(id), Ok(form))),
        Some(Endpoint::UserReactivation),
    )
    .await
}

pub(super) async fn resend_invitation(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let (Ok(id), Ok(form)) = (id.parse(), Form::parse(request).await) else {
        return invite_resend::django_fallback(browser);
    };
    if form.value("method").is_some() {
        return invite_resend::django_fallback(browser);
    }
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::ResendInvite(id), Ok(form))),
        Some(Endpoint::InviteResend),
    )
    .await
}

pub(super) async fn create_email_invite(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return invite_create::django_fallback(browser);
    };
    let minutes = state
        .invite_resend_policy
        .as_deref()
        .and_then(invite_resend::Policy::initial_minutes)
        .expect("initial email invitations configured");
    let Some(change) = invite_create::Change::from_form(&form, minutes) else {
        return invite_create::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::CreateEmailInvite(&change), Ok(form))),
        Some(Endpoint::InviteCreate),
    )
    .await
}

pub(super) async fn create_multiuse_invite(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return multiuse_invite_write::django_fallback(browser);
    };
    let minutes = state
        .multiuse_invite_default_minutes
        .expect("multiuse invite writes configured");
    let Some(change) = MultiuseInviteChange::from_form(&form, minutes) else {
        return multiuse_invite_write::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::CreateMultiuseInvite(&change), Ok(form))),
        Some(Endpoint::MultiuseInviteWrite),
    )
    .await
}

pub(super) async fn revoke_link_invitation(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    revoke_invitation(state, peer, &id, InviteKind::Link, request).await
}

async fn revoke_invitation(
    state: UserReads,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    id: &str,
    kind: InviteKind,
    request: Request,
) -> Response {
    if !numeric_group_path(id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(id) = id.parse() else {
        return invitation_write::django_fallback(browser);
    };
    let Ok(form) = Form::parse(request).await else {
        return invitation_write::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::RevokeInvitation(kind, id), Ok(form))),
        Some(Endpoint::InvitationList),
    )
    .await
}

pub(super) async fn write_edit_typing(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    if !numeric_group_path(&id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Ok(id) = id.parse() else {
        return typing_write::django_fallback(request.uri().path().starts_with("/json/"));
    };
    typing_from_request(state, peer, request, Some(id)).await
}

async fn typing_from_request(
    state: UserReads,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
    edit: Option<i64>,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return typing_write::django_fallback(browser);
    };
    let Some(typing) = Typing::from_form(&form, edit) else {
        return typing_write::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::WriteTyping(&typing), Ok(form))),
        Some(Endpoint::Typing),
    )
    .await
}

pub(super) async fn write_message_content(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    if !numeric_group_path(&id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let (Ok(id), Ok(form)) = (id.parse(), Form::parse(request).await) else {
        return read_message::django_fallback(browser);
    };
    let limit = state
        .scheduled_writes
        .as_ref()
        .expect("message content writes configured")
        .max_message_length;
    let Some(change) = MessageContentChange::from_form(id, &form, limit) else {
        return read_message::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::WriteMessageContent(&change), Ok(form))),
        Some(Endpoint::MessageContentWrite),
    )
    .await
}

pub(super) async fn write_message_delete(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    if !numeric_group_path(&id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let (Ok(id), Ok(form)) = (id.parse(), Form::parse(request).await) else {
        return read_message::django_fallback(browser);
    };
    if form.value("method").is_some() {
        return read_message::django_fallback(browser);
    }
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::WriteMessageDelete(id), Ok(form))),
        Some(Endpoint::MessageDeleteWrite),
    )
    .await
}

pub(super) async fn write_topic_delete(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    if !numeric_group_path(&id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let (Ok(id), Ok(form)) = (id.parse(), Form::parse(request).await) else {
        return topic_delete_write::django_fallback(browser);
    };
    let Some(change) = TopicDelete::from_form(id, &form) else {
        return topic_delete_write::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::WriteTopicDelete(&change), Ok(form))),
        Some(Endpoint::TopicDeleteWrite),
    )
    .await
}

pub(super) async fn send_message(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Some(form) = scheduled_messages::write_form(request).await else {
        return message_fetch_read::django_fallback(browser);
    };
    let config = state
        .scheduled_writes
        .as_ref()
        .expect("message sends configured");
    let native_attachments = state.native_events.is_some() && state.attachment_upload.is_some();
    let Some(input) = message_send::Input::from_form(
        &form,
        config.max_message_length,
        native_attachments,
        config.native_outgoing_webhooks || config.native_embedded_bots,
    ) else {
        return message_fetch_read::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::SendMessage(&input), Ok(form))),
        Some(Endpoint::SendMessage),
    )
    .await
}

pub(super) async fn create_bot(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse_without_uploads(request).await else {
        return bot_reads::django_fallback(browser);
    };
    let policy = state
        .bot_create_policy
        .as_ref()
        .expect("bot creation configured");
    let Some(bot) = policy.input(&form) else {
        return bot_reads::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::BotCreate(&bot), Ok(form))),
        Some(Endpoint::BotCreate),
    )
    .await
}

pub(super) async fn create_user(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(form) = Form::parse(request).await else {
        return user_create::django_fallback(browser);
    };
    let policy = state
        .user_create_policy
        .as_ref()
        .expect("account creation configured");
    let Some(account) = policy.input(&form) else {
        return user_create::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::UserCreate(&account), Ok(form))),
        Some(Endpoint::UserCreate),
    )
    .await
}

pub(super) async fn report_message(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Ok(id) = id.parse() else {
        return message_report::django_fallback(browser);
    };
    let Ok(form) = Form::parse(request).await else {
        return message_report::django_fallback(browser);
    };
    let Some(input) = message_report::Input::from_form(id, &form) else {
        return message_report::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::MessageReport(&input), Ok(form))),
        Some(Endpoint::MessageReport),
    )
    .await
}

pub(super) async fn send_welcome_message(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Some(form) = scheduled_messages::write_form(request).await else {
        return welcome_message::django_fallback(browser);
    };
    let Some(text) = welcome_message::from_form(&form).map(str::to_owned) else {
        return welcome_message::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::SendWelcomeMessage(&text), Ok(form))),
        Some(Endpoint::WelcomeMessage),
    )
    .await
}

pub(super) async fn render_message_preview(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Some(form) = scheduled_messages::write_form(request).await else {
        return message_render::django_fallback(browser);
    };
    let config = state
        .scheduled_writes
        .as_ref()
        .expect("message rendering configured");
    let Some(input) = message_render::Input::from_form(&form, config) else {
        return message_render::django_fallback(browser);
    };
    respond(
        state,
        peer,
        uri,
        headers,
        Some((WriteOperation::RenderMessage(&input), Ok(form))),
        Some(Endpoint::MessageRender),
    )
    .await
}

pub(super) async fn create_scheduled_message(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    write_scheduled_message(state, peer, None, request).await
}

pub(super) async fn create_reminder(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    if Locales::for_request(&headers) != "en" {
        return reminder_write::django_fallback(browser);
    }
    let Some(form) = scheduled_messages::write_form(request).await else {
        return reminder_write::django_fallback(browser);
    };
    let limit = state
        .scheduled_writes
        .as_ref()
        .and_then(|config| config.reminder_note_limit)
        .expect("reminder POST configured");
    let Some(input) = ReminderWrite::from_form(&form, limit) else {
        return reminder_write::django_fallback(browser);
    };
    let write = WriteOperation::ScheduleReminder(&input);
    respond(state, peer, uri, headers, Some((write, Ok(form))), None).await
}

pub(super) async fn edit_scheduled_message(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    if !numeric_group_path(&id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Ok(id) = id.parse() else {
        return scheduled_messages::django_fallback(request.uri().path().starts_with("/json/"));
    };
    write_scheduled_message(state, peer, Some(id), request).await
}

async fn write_scheduled_message(
    state: UserReads,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    id: Option<i64>,
    request: Request,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let browser = uri.path().starts_with("/json/");
    let Some(form) = scheduled_messages::write_form(request).await else {
        return scheduled_messages::django_fallback(browser);
    };
    let scheduled;
    let write = if let Some(id) = id
        && let Some(timestamp) = scheduled_messages::reschedule_timestamp(&form)
    {
        WriteOperation::RescheduleMessage { id, timestamp }
    } else {
        let Some(config) = state
            .scheduled_writes
            .as_ref()
            .filter(|config| config.message_writes)
        else {
            return scheduled_messages::django_fallback(browser);
        };
        if let Some(input) = ScheduledWrite::from_form(&form, id, config.clone()) {
            scheduled = input;
            WriteOperation::ScheduleMessage(&scheduled)
        } else if let Err(error) = scheduled_parameters::check(&form, id.is_none(), config.channels)
        {
            WriteOperation::InvalidSchedule {
                create: id.is_none(),
                error,
            }
        } else {
            return scheduled_messages::django_fallback(browser);
        }
    };
    respond(state, peer, uri, headers, Some((write, Ok(form))), None).await
}

fn thumbnail_error(error: impl std::fmt::Display) -> ApiError {
    eprintln!("Could not confirm scheduled message thumbnail: {error}");
    ApiError::NotificationUnavailable
}

async fn prepare_scheduled_operation<'a>(
    write: WriteOperation<'_>,
    transaction: tokio_postgres::Transaction<'a>,
    sender: i32,
    realm: i32,
    state: &UserReads,
) -> Result<Preparation<'a>, ApiError> {
    Ok(match write {
        WriteOperation::ScheduleMessage(input) => {
            input
                .prepare(transaction, sender, realm, &state.locales)
                .await?
        }
        WriteOperation::ScheduleReminder(input) => {
            input
                .prepare(
                    transaction,
                    sender,
                    realm,
                    state
                        .scheduled_writes
                        .as_ref()
                        .expect("reminder POST configured"),
                    &state.locales,
                )
                .await?
        }
        _ => unreachable!("only scheduled creates or edits prepare before charging quota"),
    })
}

async fn require_scheduled_write<'a>(
    prepared: Preparation<'a>,
    create: bool,
    activity: &ActivityPublisher,
) -> Result<super::scheduled_write::Prepared<'a>, ApiError> {
    match prepared {
        Preparation::Ready(write) => Ok(write),
        Preparation::Missing => Err(ApiError::ScheduledJobNotFound(JobKind::Message)),
        Preparation::Delivered => Err(ApiError::ScheduledMessageAlreadySent),
        Preparation::InvalidUser(id) => Err(ApiError::ScheduledInvalidUser(id)),
        Preparation::DeactivatedUser(email) => Err(ApiError::ScheduledDeactivatedUser(email)),
        Preparation::ChannelError(error) => Err(ApiError::ScheduledChannel(error)),
        Preparation::OwnerAlert(tx, alert, error, jobs) => {
            let notification = alert
                .write(&tx, activity)
                .await
                .map_err(|_| ApiError::NotificationUnavailable)?;
            if create {
                tx.commit().await?;
                notification
                    .publish()
                    .await
                    .map_err(|_| ApiError::NotificationUnavailable)?;
                activity
                    .enqueue_thumbnails(&jobs)
                    .await
                    .map_err(thumbnail_error)?;
            } else {
                tx.rollback().await?;
            }
            Err(ApiError::ScheduledChannel(error))
        }
        Preparation::RejectedAfterRender(error, jobs) => {
            activity
                .enqueue_thumbnails(&jobs)
                .await
                .map_err(thumbnail_error)?;
            Err(ApiError::ScheduledChannel(error))
        }
        Preparation::NeedsTime => Err(ApiError::ScheduledDeliveryTimeNotInFuture),
        Preparation::BadHeader(reason) | Preparation::Rejected(reason) => {
            Err(ApiError::ScheduledBadRequest(reason))
        }
        Preparation::Delegate => unreachable!("delegation precedes recording activity"),
    }
}

fn delivery_time(timestamp: i64) -> Result<SystemTime, ApiError> {
    let seconds =
        u64::try_from(timestamp).map_err(|_| ApiError::ScheduledDeliveryTimeNotInFuture)?;
    let delivery = SystemTime::UNIX_EPOCH + Duration::from_secs(seconds);
    if delivery <= SystemTime::now() {
        return Err(ApiError::ScheduledDeliveryTimeNotInFuture);
    }
    Ok(delivery)
}

pub(super) async fn write_saved_snippet_detail(
    State(state): State<UserReads>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return StatusCode::NOT_FOUND.into_response();
    }
    // An integer outside the storage range can still be used with a no-op edit.
    let id = id.parse::<i64>().ok();
    let write = if request.method() == Method::DELETE {
        WriteOperation::DeleteSnippet(id)
    } else {
        WriteOperation::EditSnippet(id)
    };
    respond_write(state, peer, request, write).await
}

async fn respond_write(
    state: UserReads,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
    write: WriteOperation<'_>,
) -> Response {
    let (uri, headers) = (request.uri().clone(), request.headers().clone());
    let form = Form::parse(request).await;
    if matches!(
        write,
        WriteOperation::SetDmPin | WriteOperation::UpdateUserTopic
    ) && form.as_ref().is_ok_and(|form| {
        form.post_value("method")
            .is_some_and(|method| method != "POST")
    }) {
        return dm_pin::method_not_allowed(&headers);
    }
    let delegate = match write {
        WriteOperation::UpdateUserTopic => form
            .as_ref()
            .is_ok_and(|f| f.value("topic").is_some_and(|topic| topic.contains('\0'))),
        // Leave the deprecated endpoint's parameter errors to Django, before
        // either backend records request activity or consumes rate-limit quota.
        WriteOperation::UpdateMutedTopic => !form
            .as_ref()
            .is_ok_and(|f| TopicUpdate::from_legacy(f).is_some()),
        _ => false,
    };
    if delegate {
        return user_topics::django_fallback(uri.path().starts_with("/json/"));
    }
    respond(state, peer, uri, headers, Some((write, form)), None).await
}

async fn respond(
    state: UserReads,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    uri: Uri,
    headers: HeaderMap,
    form: Option<(WriteOperation<'_>, Result<Form, FormError>)>,
    endpoint: Option<Endpoint>,
) -> Response {
    respond_with_target(state, peer, uri, headers, form, endpoint, None).await
}

async fn respond_with_target(
    state: UserReads,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    uri: Uri,
    headers: HeaderMap,
    form: Option<(WriteOperation<'_>, Result<Form, FormError>)>,
    endpoint: Option<Endpoint>,
    target: Option<&str>,
) -> Response {
    let language = Locales::for_request(&headers);
    let endpoint = endpoint.unwrap_or_else(|| match uri.path() {
        saved_snippets::PATH | saved_snippets::SESSION_PATH => Endpoint::SavedSnippets,
        drafts::PATH | drafts::SESSION_PATH => Endpoint::Drafts,
        attachments::PATH | attachments::SESSION_PATH => Endpoint::Attachments,
        bot_storage::PATH | bot_storage::SESSION_PATH => Endpoint::BotStorage,
        bot_reads::PATH | bot_reads::SESSION_PATH => Endpoint::Bots,
        linkifiers::PATH | linkifiers::SESSION_PATH => Endpoint::Linkifiers,
        realm_domains::PATH | realm_domains::SESSION_PATH => Endpoint::RealmDomains,
        channel_details::OWN_PATH | channel_details::OWN_SESSION_PATH => Endpoint::OwnSubscriptions,
        super::realm_presence::PATH | super::realm_presence::SESSION_PATH => {
            Endpoint::RealmPresence
        }
        realm_emoji::PATH | realm_emoji::SESSION_PATH => Endpoint::RealmEmoji,
        realm_assets::ICON_PATH | realm_assets::ICON_SESSION_PATH => Endpoint::RealmIcon,
        realm_assets::LOGO_PATH | realm_assets::LOGO_SESSION_PATH => Endpoint::RealmLogo,
        custom_profile_fields::PATH | custom_profile_fields::SESSION_PATH => {
            Endpoint::CustomProfileFields
        }
        navigation_views::PATH | navigation_views::SESSION_PATH => Endpoint::NavigationViews,
        channel_folders::PATH | channel_folders::SESSION_PATH => Endpoint::ChannelFolders,
        channel_id::PATH | channel_id::SESSION_PATH => Endpoint::ChannelId,
        group_listing_request::PATH | group_listing_request::SESSION_PATH => Endpoint::UserGroups,
        user_topics::PATH
        | user_topics::SESSION_PATH
        | user_topics::MUTED_PATH
        | user_topics::MUTED_SESSION_PATH => Endpoint::UserTopics,
        realm_exports::PATH | realm_exports::SESSION_PATH => Endpoint::RealmExports,
        scheduled_messages::PATH | scheduled_messages::SESSION_PATH => Endpoint::ScheduledMessages,
        scheduled_messages::REMINDERS_PATH | scheduled_messages::SESSION_REMINDERS_PATH => {
            Endpoint::Reminders
        }
        "/api/v1/users" | "/json/users" => Endpoint::UserDirectory,
        _ => Endpoint::AlertWords,
    });
    let attachment_url = matches!(endpoint, Endpoint::AttachmentUrl);
    let native_attachments = state.native_events.is_some() && state.attachment_upload.is_some();
    let billing_redirect = matches!(endpoint, Endpoint::SelfHostedBilling { redirect: true });
    let thumbnail = if matches!(endpoint, Endpoint::ThumbnailStatus) {
        Some(
            state
                .thumbnail_readiness
                .as_deref()
                .expect("thumbnail readiness policy is configured"),
        )
    } else {
        None
    };
    let attachment = if attachment_url {
        let Some(selection) = attachment_url::Selection::from_uri_path(uri.path()) else {
            return attachment_url::django_fallback(uri.path().starts_with("/json/"));
        };
        Some(selection)
    } else if thumbnail.is_some() {
        let Some(selection) = uri
            .path()
            .strip_prefix("/api/v1/thumbnail/status/")
            .or_else(|| uri.path().strip_prefix("/json/thumbnail/status/"))
            .and_then(attachment_url::Selection::from_path_id)
        else {
            return thumbnail_read::django_fallback(uri.path().starts_with("/json/"));
        };
        Some(selection)
    } else {
        None
    };
    let browser_session = if (billing_redirect || uri.path().starts_with("/json/"))
        && !(attachment_url && headers.contains_key(header::AUTHORIZATION))
    {
        state.sessions.as_deref()
    } else {
        None
    };
    let browser = browser_session.is_some();
    let mut clear_session_cookie = false;
    let mut renewed_session_cookie = None;
    let mut rate_limit = None;
    let mut asset_reply = None;
    let mut delegate = false;
    let data = async {
        let (requested_write, form) = match form {
            Some((write, form)) => (Some(write), Some(form.map_err(ApiError::Form)?)),
            None => (None, None),
        };
        let write = match (
            requested_write,
            form.as_ref().and_then(|form| form.post_value("method")),
        ) {
            (Some(write), Some("GET" | "HEAD")) if write.is_post() => None,
            (Some(WriteOperation::AddAlertWords), Some("DELETE")) => {
                Some(WriteOperation::RemoveAlertWords)
            }
            (Some(write), Some(method)) if write.is_post() && method != "POST" => {
                return Err(ApiError::UnsupportedMethodOverride(endpoint));
            }
            _ => requested_write,
        };
        let activity_name = match write {
            Some(WriteOperation::CreateDrafts) => "create_drafts",
            Some(WriteOperation::EditDraft(_)) => "edit_draft",
            Some(WriteOperation::SetDmPin) => "update_dm_conversation_pin",
            Some(WriteOperation::UpdateUserTopic) => endpoint.activity_name(),
            Some(WriteOperation::UpdateMutedTopic) => "update_muted_topic",
            Some(WriteOperation::WriteMutedUser(change)) => change.activity_name(),
            Some(WriteOperation::WriteDefaultChannels(change)) => change.activity_name(),
            Some(WriteOperation::WriteMessageInteraction(change)) => change.activity_name(),
            Some(WriteOperation::CreateVideoCall(..) | WriteOperation::RegisterEvents(_) | WriteOperation::DeactivateRealm(_) | WriteOperation::OAuthVideoCall(_)) => endpoint.activity_name(),
            Some(WriteOperation::OnboardingWrite(_) | WriteOperation::TestPush(_) | WriteOperation::E2eeTestPush(_)) => endpoint.activity_name(),
            Some(WriteOperation::RealmUserDefaults(_) | WriteOperation::WriteGroupMetadata(_)) => endpoint.activity_name(),
            Some(WriteOperation::WriteDevice(change)) => change.activity_name(),
            Some(WriteOperation::WriteApiKey(target)) => target.activity_name(),
            Some(WriteOperation::WriteChannelCreate(_) | WriteOperation::WriteRealmExport(_) | WriteOperation::DeleteRealmExport(_) | WriteOperation::DeleteAttachment(_) | WriteOperation::UploadAttachment(_)) => endpoint.activity_name(),
            Some(WriteOperation::WriteChannelMutation(change)) => change.activity_name(),
            Some(WriteOperation::WriteBotSettings(_)) => endpoint.activity_name(),
            Some(WriteOperation::WriteRealmSettings(_)) => endpoint.activity_name(),
            Some(WriteOperation::WriteRealmAsset(change)) => change.activity_name(),
            Some(WriteOperation::WriteUserName(change)) => change.activity_name(),
            Some(WriteOperation::UploadAvatar(_)) => endpoint.activity_name(),
            Some(WriteOperation::ResetAvatar) => endpoint.activity_name(),
            Some(WriteOperation::WriteGroupSubgroups(_)) => endpoint.activity_name(),
            Some(WriteOperation::WriteGroupDeactivate(_)) => endpoint.activity_name(),
            Some(WriteOperation::WriteMessageContent(_) | WriteOperation::WriteMessageDelete(_) | WriteOperation::WriteTopicDelete(_)
                | WriteOperation::WriteOwnSubscription(_)) => endpoint.activity_name(),
            Some(WriteOperation::WriteGroupMembership(_) | WriteOperation::WriteGroupCreate(_)) => endpoint.activity_name(),
            Some(WriteOperation::WritePushToken(change)) => change.activity_name(),
            Some(WriteOperation::WritePushRegistration(_)) => endpoint.activity_name(),
            Some(WriteOperation::DeactivateUser(_)) => endpoint.activity_name(),
            Some(WriteOperation::ReactivateUser(_)) => endpoint.activity_name(),
            Some(WriteOperation::ResendInvite(_) | WriteOperation::CreateEmailInvite(_)) => endpoint.activity_name(),
            Some(WriteOperation::CreateMultiuseInvite(_)) => endpoint.activity_name(),
            Some(WriteOperation::RealmDomain(change)) => match change {
                RealmDomainChange::Add(..) => "create_realm_domain",
                RealmDomainChange::Update(..) => "patch_realm_domain",
                RealmDomainChange::Remove(_) => "delete_realm_domain",
            },
            Some(WriteOperation::RealmPlayground(change)) => match change {
                RealmPlaygroundChange::Add { .. } => "add_realm_playground",
                RealmPlaygroundChange::Remove(_) => "delete_realm_playground",
            },
            Some(WriteOperation::ChannelFolder(change)) => match change {
                ChannelFolderChange::Add { .. } => "create_channel_folder",
                ChannelFolderChange::Reorder(_) => "reorder_realm_channel_folders",
                ChannelFolderChange::Update(..) => "update_channel_folder",
            },
            Some(WriteOperation::ProfileField(change)) => match change {
                ProfileFieldChange::Add(..) => "create_realm_custom_profile_field",
                ProfileFieldChange::Update(..) => "update_realm_custom_profile_field",
                ProfileFieldChange::Remove(_) => "delete_realm_custom_profile_field",
                ProfileFieldChange::Reorder(_) => "reorder_realm_custom_profile_fields",
            },
            Some(WriteOperation::RealmLinkifier(change)) => match change {
                RealmLinkifierChange::Add(_) => "create_linkifier",
                RealmLinkifierChange::Update(..) => "update_linkifier",
                RealmLinkifierChange::Remove(_) => "delete_linkifier",
                RealmLinkifierChange::Reorder(_) => "reorder_linkifiers",
            },
            Some(WriteOperation::WriteStatus(input)) => match input.target {
                StatusTarget::Own => "update_user_status_backend",
                StatusTarget::Admin(_) => "update_user_status_admin",
            },
            Some(WriteOperation::CreateSnippet) => "create_saved_snippet",
            Some(WriteOperation::CreateNavigationView) => "add_navigation_view",
            Some(WriteOperation::EditNavigationView(_)) => "update_navigation_view",
            Some(WriteOperation::DeleteNavigationView(_)) => "remove_navigation_view",
            Some(WriteOperation::EditSnippet(_)) => "edit_saved_snippet",
            Some(WriteOperation::DeleteSnippet(_)) => "delete_saved_snippet",
            Some(WriteOperation::AddAlertWords) => "add_alert_words",
            Some(WriteOperation::RemoveAlertWords) => "remove_alert_words",
            Some(WriteOperation::DeleteDraft(_)) => "delete_draft",
            Some(WriteOperation::DeleteScheduledJob(kind, _)) => kind.delete_activity(),
            Some(WriteOperation::ScheduleMessage(input)) if input.id.is_none() => "create_scheduled_message_backend",
            Some(WriteOperation::ScheduleReminder(_)) => "create_reminders_message_backend",
            Some(WriteOperation::InvalidSchedule { create: true, .. }) => "create_scheduled_message_backend",
            Some(WriteOperation::InvalidSchedule { create: false, .. }) => "update_scheduled_message_backend",
            Some(WriteOperation::ScheduleMessage(_) | WriteOperation::RescheduleMessage { .. }) => "update_scheduled_message_backend",
            Some(WriteOperation::DeleteBotStorage) => "remove_storage",
            Some(WriteOperation::UpdateBotStorage) => "update_storage",
            Some(WriteOperation::RenderMessage(_) | WriteOperation::SendMessage(_) | WriteOperation::SendWelcomeMessage(_) | WriteOperation::MessageReport(_) | WriteOperation::UserCreate(_) | WriteOperation::BotCreate(_) | WriteOperation::SessionApiKey(_)) => endpoint.activity_name(),
            Some(WriteOperation::WriteMessageFlags(_) | WriteOperation::WriteMessageNarrowFlags(..)) => endpoint.activity_name(),
            Some(WriteOperation::MarkChannelRead(selection)) => selection.activity_name(),
            Some(WriteOperation::MarkAllRead) => "mark_all_as_read",
            Some(WriteOperation::UserSettings(change)) => change.activity_name(),
            Some(WriteOperation::ZCommand(_)) => endpoint.activity_name(),
            Some(WriteOperation::UpdatePresence(_)) => endpoint.activity_name(),
            Some(WriteOperation::ProfileData(change)) => change.activity_name(),
            Some(WriteOperation::WriteTyping(typing)) => typing.activity_name(),
            Some(WriteOperation::UploadEmoji(_)) => endpoint.activity_name(),
            Some(WriteOperation::DeactivateEmoji(_)) => "delete_emoji",
            Some(WriteOperation::RevokeInvitation(kind, _)) => kind.activity_name(),
            Some(WriteOperation::WriteSubscriptions { bulk: true, .. }) => "update_subscription_properties_backend",
            Some(WriteOperation::WriteSubscriptions { bulk: false, .. }) => "update_subscriptions_property",
            None => endpoint.activity_name(),
        };
        let form_client = if requested_write.is_some_and(WriteOperation::is_post) {
            form.as_ref().and_then(|form| form.value("client"))
        } else {
            None
        };
        let request_client = client_name(form_client, uri.query(), &headers);
        let mut scheduled_writer = None;
        let mut prepared = Preparation::Delegate;
        let mut realm_writer = None;
        let mut prepared_realm = None;
        let mut prepared_profile = None;
        let mut prepared_emoji_upload = None;
        let mut prepared_emoji = None;
        let mut prepared_invitation = None;
        let mut prepared_invite_resend = None;
        let mut prepared_invite_create = None;
        let mut prepared_realm_deactivation = None;
        let mut onboarding_writer = None;
        let mut onboarding_reminder = None;
        let mut prepared_push = None;
        let mut prepared_e2ee_push = None;
        let mut prepared_multiuse_invite = None;
        let mut default_channel_writer = None;
        let mut prepared_defaults = None;
        let mut interaction_writer = None;
        let mut prepared_interaction = message_interaction_write::Preparation::Delegate;
        let mut exports = None;
        let mut message_preview = None;
        let mut send_writer = None;
        let mut prepared_send = None;
        let mut welcome_writer = None;
        let mut prepared_welcome = None;
        let mut report_writer = None;
        let mut confirmation_writer = None;
        let mut prepared_report = None;
        let mut create_user_writer = None;
        let mut prepared_user_create = None;
        let mut create_bot_writer = None;
        let mut prepared_bot_create = None;
        let mut pending_reauthentication = None;
        let mut prepared_oauth = None;
        let mut typing_notice = None;
        let mut history = None;
        let mut message = None;
        let mut matches = None;
        let mut page = None;
        let mut summary = None;
        let mut flag_window = None;
        let mut attachment_writer = None;
        let mut prepared_attachment = None;
        let mut thumbnail_ready = None;
        let mut email_writer = None;
        let mut channel_email = None;
        let mut group_writer = None;
        let mut prepared_group_metadata = None;
        let mut prepared_api_key = None;
        let mut prepared_own_subscription = None;
        let mut prepared_group_subgroups = None;
        let mut prepared_group_deactivate = None;
        let mut prepared_group_create = None;
        let mut prepared_channel_create = None;
        let mut prepared_channel_mutation = None;
        let mut prepared_realm_export = None;
        let mut prepared_export_delete = None;
        let mut prepared_attachment_delete = None;
        let mut prepared_attachment_upload = None;
        let mut prepared_user_deactivation = None;
        let mut prepared_user_reactivation = None;
        let mut prepared_bot_settings = None;
        let mut prepared_realm_settings = None;
        let mut prepared_realm_asset = None;
        let mut prepared_user_name = None;
        let mut prepared_avatar_upload = None;
        let mut prepared_avatar_reset = None;
        let mut message_content_writer = None;
        let mut prepared_message_delete = None;
        let mut prepared_message_content = message_content_write::Preparation::Delegate;
        let mut registration_writer = None;
        let mut prepared_push_registration = None;
        let mut prepared_group_membership = None;
        let bots;
        let (database, user_id, realm_id, is_bot, client_id) = if let Some(sessions) = browser_session {
            let subdomain =
                subdomain(&headers, &state.external_host).ok_or(ApiError::InvalidHost)?;
            let (user, database) = match sessions
                .lookup(&state.database, &headers)
                .await
                .map_err(ApiError::database_unavailable)?
            {
                SessionLookup::User(user, database) => (user, database),
                SessionLookup::Anonymous { clear_cookie } => {
                    clear_session_cookie = clear_cookie;
                    if matches!(endpoint, Endpoint::FetchMessages)
                        && write.is_none()
                        && !headers.contains_key(header::AUTHORIZATION)
                        && let Some(response) = state.prepare_public_message_fetch(&subdomain, &request_client, uri.query()).await?
                    {
                        return Ok(response);
                    }
                    if matches!(
                        endpoint,
                        Endpoint::ReadMessage(_)
                            | Endpoint::FetchMessages
                            | Endpoint::MessageSummary
                            | Endpoint::ChannelTopics(_)
                            | Endpoint::SelfHostedBilling { .. }
                    ) || matches!(endpoint, Endpoint::SessionApiKey)
                        && !state.password_api_key_policy.as_ref().is_some_and(|policy| policy.standalone())
                    {
                        delegate = true;
                        return Ok(String::new());
                    }
                    if let Endpoint::ChannelIcon(channel) = endpoint {
                        let database = state.database.client().await.map_err(ApiError::database_unavailable)?;
                        let realm = database.query_opt(
                            "SELECT id FROM zulip.zerver_realm WHERE string_id = $1 AND NOT deactivated",
                            &[&subdomain],
                        ).await?.ok_or(ApiError::MissingAuthentication)?.try_get::<_, i32>(0)?;
                        asset_reply = Some(channel_icon_reply(&state, &database, None, realm, channel, uri.query()).await?);
                        return Ok(String::new());
                    }
                    if matches!(endpoint, Endpoint::UserDirectory) && requested_write.is_none() {
                        let database = state.database.client().await.map_err(ApiError::database_unavailable)?;
                        let realm = database.query_opt(
                            "SELECT id FROM zulip.zerver_realm WHERE string_id = $1 AND NOT deactivated",
                            &[&subdomain],
                        ).await?.ok_or(ApiError::MissingAuthentication)?.try_get::<_, i32>(0)?;
                        let fields = directory_fields(&state, &database, None, realm, uri.query()).await?;
                        return Ok(format!("{{\"result\":\"success\",\"msg\":\"\",{fields}}}\n"));
                    }
                    return Err(ApiError::MissingAuthentication);
                }
            };
            if billing_redirect
                && (!user.active || user.realm_deactivated || user.is_bot || user.subdomain != subdomain)
            {
                delegate = true;
                return Ok(String::new());
            }
            if requested_write.is_some() {
                // Django only accepts the form token on a physical POST.
                let form_token = form
                    .as_ref()
                    .filter(|_| requested_write.is_some_and(WriteOperation::is_post))
                    .and_then(|form| form.post_value("csrfmiddlewaretoken"));
                state
                    .web_post_scheme
                    .expect("web write route configured")
                    .validate(&headers, sessions.csrf_cookie(&headers), form_token)
                    .map_err(ApiError::Csrf)?;
            }
            if let Some(WriteOperation::SessionApiKey(_)) = write {
                let policy = state.password_api_key_policy.as_ref().expect("reauthentication configured");
                let account = policy.session_account(&database, user.id, user.realm_id).await?;
                let directory = state.ldap_directory.as_deref().filter(|directory| {
                    policy.standalone() && user.subdomain == subdomain && directory.configured_for(&subdomain)
                });
                let email = match (account.as_ref(), directory) {
                    (Some(account), _) => Some(account.email.clone()),
                    (None, Some(directory)) => directory.session_email(&database, user.realm_id, user.id).await?,
                    (None, None) => None,
                };
                let slot = policy.verification_slot();
                let available = slot.is_some();
                let (Some(email), Some(slot)) = (email, slot) else {
                    if policy.standalone() {
                        return Err(if available {
                            ApiError::BadRequest("Password is incorrect.")
                        } else {
                            ApiError::DatabaseUnavailable
                        });
                    }
                    delegate = true;
                    return Ok(String::new());
                };
                pending_reauthentication = Some((email, account, directory, slot));
            }
            if let Some(WriteOperation::WriteOwnSubscription(change)) = write {
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                let limit = state.own_subscription_write_limit.expect("subscription writers configured");
                let profile = state.directory_rehearsal.as_ref().map(|directory| &directory.presentation);
                prepared_own_subscription = change.prepare(writer.transaction().await?, user.realm_id, user.id, limit, profile)
                    .await.map_err(ApiError::database_unavailable)?;
                if prepared_own_subscription.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::WriteApiKey(target)) = write {
                let manifest = state.api_key_cache_manifest.as_ref().expect("API key cache configured");
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_api_key = Some(target.prepare(writer.transaction().await?, user.id, user.realm_id, manifest, state.native_events.is_some()).await?);
                if matches!(prepared_api_key, Some(api_key_write::Preparation::Delegate)) {
                    if state.native_events.is_some() {
                        return Err(ApiError::RestrictedTargetUser);
                    }
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::WriteGroupSubgroups(change)) = write {
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_group_subgroups = change.prepare(writer.transaction().await?, user.id, user.realm_id).await?;
                if prepared_group_subgroups.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::WriteGroupDeactivate(group)) = write {
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_group_deactivate = group_deactivate_write::Prepared::prepare(writer.transaction().await?, user.id, user.realm_id, group).await?;
                if prepared_group_deactivate.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::WriteUserName(change)) = write {
                let cache = state.user_name_cache.as_ref().expect("user name cache is configured");
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_user_name = change.prepare(writer.transaction().await?, user.id, user.realm_id, cache).await?;
                if prepared_user_name.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::UploadAvatar(input)) = write {
                let policy = state.own_profile_rehearsal.as_deref().expect("avatar presentation is configured");
                let config = state.avatar_upload.as_ref().expect("avatar uploads are configured");
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_avatar_upload = input.prepare(writer.transaction().await?, user.id, user.realm_id, policy, state.avatar_changes_disabled, Arc::clone(&config.storage)).await?;
                if prepared_avatar_upload.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::ResetAvatar) = write {
                let policy = state.own_profile_rehearsal.as_deref().expect("avatar presentation is configured");
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_avatar_reset = avatar_reset::prepare(writer.transaction().await?, user.id, user.realm_id, policy, state.avatar_changes_disabled, state.generated_avatars.as_deref()).await.map_err(ApiError::database_unavailable)?;
                if prepared_avatar_reset.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::DeactivateUser(target)) = write {
                let manifest = state.user_deactivation_cache.as_ref().expect("user deactivation cache is configured");
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_user_deactivation = user_deactivate::prepare(writer.transaction().await?, user.id, user.realm_id, target, manifest).await?;
                if prepared_user_deactivation.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::ReactivateUser(target)) = write {
                let manifest = state.user_reactivation_cache.as_ref().expect("user reactivation cache is configured");
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_user_reactivation = user_reactivate::prepare(writer.transaction().await?, user.id, user.realm_id, target, manifest).await?;
                if prepared_user_reactivation.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::WriteBotSettings(change)) = write {
                let manifest = state.bot_settings_cache.as_ref().expect("bot settings cache is configured");
                let avatars = state.own_profile_rehearsal.as_deref().expect("bot settings require avatar presentation");
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_bot_settings = change.prepare(writer.transaction().await?, user.id, user.realm_id, manifest, avatars).await?;
                if prepared_bot_settings.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::WriteRealmSettings(change)) = write {
                let manifest = state.realm_settings_cache.as_ref().expect("realm settings cache is configured");
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_realm_settings = change.prepare(
                    writer.transaction().await?, user.id, user.realm_id, manifest, state.video_call_policy.as_deref(),
                ).await?;
                if prepared_realm_settings.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::WriteRealmAsset(change)) = write {
                let manifest = state.realm_asset_cache.as_ref().expect("realm asset cache is configured");
                let policy = state.realm_asset_policy.as_deref().expect("realm asset policy is configured");
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_realm_asset = change.prepare(writer.transaction().await?, user.id, user.realm_id, policy, manifest).await?;
                if prepared_realm_asset.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::UploadAttachment(input)) = write {
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_attachment_upload = input.prepare(writer.transaction().await?, user.id, user.realm_id).await?;
                if prepared_attachment_upload.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::DeleteAttachment(id)) = write {
                let root = state.attachment_storage.as_ref().expect("local attachment storage is configured");
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_attachment_delete = attachment_delete::prepare(
                    writer.transaction().await?, user.id, user.realm_id, id, Arc::clone(root), native_attachments,
                ).await?;
                if prepared_attachment_delete.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::DeleteRealmExport(id)) = write {
                let Some(origin) = state.local_export_origins.get(&user.realm_id) else {
                    delegate = true;
                    return Ok(String::new());
                };
                let root = state.local_export_storage.as_ref().expect("local export storage is configured");
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_export_delete = realm_export_delete::prepare(writer.transaction().await?, user.id, user.realm_id, id, origin, Arc::clone(root)).await?;
                if prepared_export_delete.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::WriteRealmExport(change)) = write {
                let Some(origin) = state.local_export_origins.get(&user.realm_id) else {
                    delegate = true;
                    return Ok(String::new());
                };
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_realm_export = change.prepare(writer.transaction().await?, user.id, user.realm_id, origin).await?;
                if prepared_realm_export.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::WriteChannelMutation(change)) = write {
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_channel_mutation = change.prepare(writer.transaction().await?, user.id, user.realm_id).await?;
                if prepared_channel_mutation.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::WriteChannelCreate(change)) = write {
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_channel_create = change.prepare(writer.transaction().await?, user.id, user.realm_id).await.map_err(ApiError::database_unavailable)?;
                if prepared_channel_create.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::WriteGroupCreate(change)) = write {
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_group_create = change.prepare(writer.transaction().await?, user.id, user.realm_id).await?;
                if prepared_group_create.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::WriteGroupMembership(change)) = write {
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_group_membership = change.prepare(writer.transaction().await?, user.id, user.realm_id).await?;
                if prepared_group_membership.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::WriteGroupMetadata(change)) = write {
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_group_metadata = change.prepare(writer.transaction().await?, user.id, user.realm_id).await.map_err(ApiError::database_unavailable)?;
                if prepared_group_metadata.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if let Some(WriteOperation::WritePushRegistration(change)) = write {
                if user.is_bot {
                    delegate = true;
                    return Ok(String::new());
                }
                let writer = registration_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_push_registration = change.prepare(writer.transaction().await?, user.id).await?;
                if prepared_push_registration.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if user.is_bot && matches!(write, Some(WriteOperation::WritePushToken(_))) {
                delegate = true;
                return Ok(String::new());
            }
            if matches!(write, Some(WriteOperation::RealmUserDefaults(_)))
                && !realm_user_defaults_write::eligible(&database, user.id, user.realm_id).await?
            {
                delegate = true;
                return Ok(String::new());
            }
            if let Some(WriteOperation::WriteMessageInteraction(change)) = write {
                let writer = interaction_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_interaction = change.prepare(
                    writer.transaction().await?, user.id, user.realm_id,
                    state.user_status_emoji.as_deref(), state.message_read_mobile_shards.is_some(),
                    state.native_events.is_some(),
                ).await?;
                if matches!(prepared_interaction, message_interaction_write::Preparation::Delegate) {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if let Some(WriteOperation::WriteDefaultChannels(change)) = write {
                let writer = default_channel_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_defaults = change.prepare(writer.transaction().await?, user.id, user.realm_id).await?;
                if prepared_defaults.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if let Some(WriteOperation::WriteMutedUser(change)) = write
                && !change.eligible(database.as_ref(), user.id, user.realm_id).await?
            {
                delegate = true;
                return Ok(String::new());
            }
            if user.is_bot && matches!(write, Some(WriteOperation::UserSettings(_) | WriteOperation::ZCommand(_))) {
                delegate = true;
                return Ok(String::new());
            }
            if matches!(endpoint, Endpoint::RealmExports) {
                let outcome = state.read_realm_exports(&database, user.id, user.realm_id).await?;
                if matches!(outcome, realm_exports::Outcome::Delegate) {
                    delegate = true;
                    return Ok(String::new());
                }
                exports = Some(outcome);
            }
            bots = state.prepare_bot_read(endpoint, &database, user.id, user.realm_id).await?;
            if matches!(bots, Some(bot_reads::Outcome::Delegate)) {
                delegate = true;
                return Ok(String::new());
            }
            if let Some(WriteOperation::WriteMessageNarrowFlags(_, selection)) = write {
                flag_window = state.prepare_message_flags_narrow(selection, user.id, user.realm_id).await?;
                if flag_window.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if matches!(endpoint, Endpoint::FetchMessages) {
                page = state.prepare_message_fetch(user.id, user.realm_id, &request_client, uri.query()).await?;
                if page.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if matches!(endpoint, Endpoint::MessageSummary) {
                let prepared = state.prepare_message_summary(user.id, user.realm_id, uri.query(), language).await?;
                if matches!(prepared, message_summary::Preparation::Delegate) {
                    delegate = true;
                    return Ok(String::new());
                }
                summary = Some(prepared);
            }
            if matches!(endpoint, Endpoint::NarrowMatches) {
                if let Some(selection) = narrow_matches::Selection::from_query(uri.query()) {
                    matches = selection.read(&database, user.id, user.realm_id, &request_client).await?;
                }
                if matches.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if let Endpoint::ChannelEmail(selection) = endpoint {
                let config = state.channel_email.as_ref().expect("channel email configured");
                let writer = email_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                channel_email = selection.prepare(writer.transaction().await?, config, user.id, user.realm_id).await?;
                if channel_email.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if let Endpoint::ReadMessage(selection) = endpoint {
                let avatars = state.own_profile_rehearsal.as_deref().or(state.peer_profile_rehearsal.as_deref());
                let result = selection.read(&database, user.id, user.realm_id, &request_client, avatars).await?;
                if matches!(result, read_message::Outcome::Delegate) {
                    delegate = true;
                    return Ok(String::new());
                }
                message = Some(result);
            }
            if let Endpoint::MessageHistory(id, allow_empty) = endpoint {
                let result = message_history::read(&database, user.id, user.realm_id, id, allow_empty, &request_client, state.native_events.is_some()).await?;
                if matches!(result, message_history::Outcome::Delegate) {
                    delegate = true;
                    return Ok(String::new());
                }
                history = Some(result);
            }
            if let Some(WriteOperation::WriteTopicDelete(topic)) = write {
                let writer = message_content_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_message_delete = topic.prepare(writer.transaction().await?, user.id, user.realm_id).await?;
                if prepared_message_delete.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::WriteMessageDelete(id)) = write {
                let writer = message_content_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_message_delete = message_delete_write::prepare(writer.transaction().await?, user.id, user.realm_id, id).await?;
                if prepared_message_delete.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::WriteMessageContent(change)) = write {
                let config = state.scheduled_writes.as_ref().expect("message content writes configured");
                let writer = message_content_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_message_content = change.prepare(writer.transaction().await?, config, user.id, user.realm_id, native_attachments).await?;
                if matches!(prepared_message_content, message_content_write::Preparation::Delegate) {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if let Some(WriteOperation::SendMessage(input)) = write {
                let config = state.scheduled_writes.as_ref().expect("message sends configured");
                let writer = send_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_send = input.prepare(writer.transaction().await?, config, user.id, user.realm_id).await?;
                if prepared_send.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if let Some(WriteOperation::BotCreate(input)) = write {
                let policy = state.bot_create_policy.as_ref().expect("bot creation configured");
                let writer = create_bot_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                match bot_create::prepare(writer.transaction().await?, (user.id, user.realm_id), input, policy).await? {
                    bot_create::Preparation::Ready(prepared) => prepared_bot_create = Some(prepared),
                    bot_create::Preparation::Reject(message) if state.native_events.is_some() => {
                        return Err(ApiError::BadRequest(message));
                    }
                    _ => {
                        delegate = true;
                        return Ok(String::new());
                    }
                }
            }
            if let Some(WriteOperation::UserCreate(input)) = write {
                let config = state.scheduled_writes.as_ref().expect("account creation configured");
                let policy = state.user_create_policy.as_ref().expect("account creation policy configured");
                let writer = create_user_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_user_create = user_create::prepare(
                    writer.transaction().await?, (user.id, user.realm_id), input, config, policy,
                ).await?;
                if prepared_user_create.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if let Some(WriteOperation::MessageReport(input)) = write {
                let config = state.scheduled_writes.as_ref().expect("message reports configured");
                let bot = config.message_report_bot.as_deref().expect("reporting bot configured");
                let (Ok(writer), Ok(confirmation)) = tokio::join!(
                    state.database.independent_client(), state.database.independent_client(),
                ) else {
                    delegate = true;
                    return Ok(String::new());
                };
                let writer = report_writer.insert(writer);
                let confirmation = confirmation_writer.insert(confirmation);
                prepared_report = message_report::prepare(
                    (writer.transaction().await?, confirmation.transaction().await?), config,
                    bot, (user.id, user.realm_id), input,
                ).await?;
                if prepared_report.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if let Some(WriteOperation::SendWelcomeMessage(text)) = write {
                let config = state.scheduled_writes.as_ref().expect("welcome messages configured");
                let writer = welcome_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_welcome = welcome_message::prepare(writer.transaction().await?, config,
                    (user.id, user.realm_id), text, (&state.locales, language)).await?;
                if prepared_welcome.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if let Some(WriteOperation::RenderMessage(input)) = write {
                message_preview = state.prepare_message_render(user.realm_id, user.id, input).await?;
                if message_preview.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if let Some(WriteOperation::WriteTyping(typing)) = write {
                let limit = state.typing_channel_limit.expect("typing enabled");
                match typing.prepare(&database, user.id, user.realm_id, limit as usize).await? {
                    TypingOutcome::Delegate => {
                        delegate = true;
                        return Ok(String::new());
                    }
                    TypingOutcome::Notify(event, audience) => typing_notice = Some((event, audience)),
                    TypingOutcome::Quiet => {}
                }
            }
            if let Some(WriteOperation::ProfileData(change)) = write {
                let writer = realm_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_profile = change.prepare(writer.transaction().await?, user.id, user.realm_id).await?;
                if prepared_profile.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::UploadEmoji(input)) = write {
                let writer = realm_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                let profile = state.own_profile_rehearsal.as_deref().expect("emoji uploads require the avatar salt");
                let base = state.emoji_url_base.as_deref().expect("emoji URL configured");
                prepared_emoji_upload = input.prepare(writer.transaction().await?, user.id, user.realm_id, &profile.storage_salt, base).await?;
                if prepared_emoji_upload.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::DeactivateEmoji(name)) = write {
                let writer = realm_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_emoji = realm_emoji_write::Removal::prepare(writer.transaction().await?, user.id, user.realm_id, name).await?;
                if prepared_emoji.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::DeactivateRealm(change)) = write {
                let writer = realm_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                let policy = state.realm_deactivate_policy.as_deref().expect("realm deactivation configured");
                let manifest = state.user_deactivation_cache.as_deref().expect("deactivation cache configured");
                prepared_realm_deactivation = change.prepare(writer.transaction().await?, user.id, user.realm_id, policy, manifest, &state.locales).await?;
                if prepared_realm_deactivation.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::CreateEmailInvite(change)) = write {
                let writer = realm_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                let policy = state.invite_resend_policy.as_deref().expect("initial invitations configured");
                let branding = state.invitation_policy.as_deref().expect("initial invitations require branding");
                prepared_invite_create = change.prepare(writer.transaction().await?, user.id, user.realm_id, policy, branding, state.user_create_policy.as_deref()).await?;
                if prepared_invite_create.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::ResendInvite(id)) = write {
                let writer = realm_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                let policy = state.invite_resend_policy.as_deref().expect("invitation resend policy is configured");
                let branding = state.invitation_policy.as_deref().expect("invitation resends require branding");
                prepared_invite_resend = invite_resend::prepare(writer.transaction().await?, user.id, user.realm_id, id, policy, branding, state.user_create_policy.as_deref()).await?;
                if prepared_invite_resend.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::CreateMultiuseInvite(change)) = write {
                let writer = realm_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                let policy = state.invitation_policy.as_deref().expect("multiuse invite writes require branding policy");
                prepared_multiuse_invite = change.prepare(writer.transaction().await?, user.id, user.realm_id, policy, state.native_invitations()).await?;
                if prepared_multiuse_invite.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::RevokeInvitation(kind, id)) = write {
                let writer = realm_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_invitation = invitation_write::Removal::prepare(writer.transaction().await?, user.id, user.realm_id, kind, id).await?;
                if prepared_invitation.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(write) = write.filter(|write| write.is_realm_setting()) {
                let writer = realm_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_realm = prepare_realm_setting(write, writer.transaction().await?, user.id, user.realm_id).await?;
                if prepared_realm.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if let Some(write @ (WriteOperation::ScheduleMessage(_) | WriteOperation::ScheduleReminder(_))) = write {
                let writer = scheduled_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared = prepare_scheduled_operation(write, writer.transaction().await?, user.id, user.realm_id, &state).await?;
                if matches!(prepared, Preparation::Delegate) {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if let Some(attachment) = &attachment {
                let writer = attachment_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                let tx = writer.transaction().await?;
                if let Some(policy) = thumbnail {
                    let readiness = thumbnail_read::prepare(
                        &tx, attachment, user.id, user.realm_id, policy, native_attachments,
                    ).await?;
                    if matches!(readiness, thumbnail_read::Preparation::Delegate) {
                        delegate = true;
                        return Ok(String::new());
                    }
                    thumbnail_ready = Some(readiness);
                } else {
                    match attachment.check_access(&tx, user.id, user.realm_id).await? {
                        attachment_url::Access::Allowed => {},
                        access if native_attachments => {
                            return Err(match access {
                                attachment_url::Access::Missing => ApiError::AttachmentMissing,
                                attachment_url::Access::Forbidden => ApiError::AttachmentForbidden,
                                attachment_url::Access::Allowed => unreachable!(),
                            });
                        }
                        _ => {
                            delegate = true;
                            return Ok(String::new());
                        }
                    }
                }
                prepared_attachment = Some(tx);
            }
            if let Some(WriteOperation::OAuthVideoCall(input)) = write {
                let policy = state.oauth_video_call_policy.as_deref().expect("OAuth video calls configured");
                prepared_oauth = policy.prepare(&database, user.id, user.realm_id, input.provider)
                    .await.map_err(ApiError::database_unavailable)?;
                if prepared_oauth.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if let Some(WriteOperation::E2eeTestPush(input)) = write {
                let bouncer = state.push_test_policy.as_ref().expect("push bouncer configured");
                prepared_e2ee_push = push_e2ee_test::prepare(&database, bouncer, input, user.id, user.realm_id).await?;
                if prepared_e2ee_push.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if let Some(WriteOperation::TestPush(input)) = write {
                let policy = state.push_test_policy.as_ref().expect("push bouncer configured");
                prepared_push = policy.prepare(&database, (user.id, user.realm_id), input).await?;
                if prepared_push.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if let Some(WriteOperation::OnboardingWrite(input)) = write {
                let policy = state.onboarding_write_policy.as_ref().expect("onboarding configured");
                if user.is_bot || !policy.contains(&input.step) {
                    delegate = true;
                    return Ok(String::new());
                }
                if let Some(delay) = input.delay {
                    let Some(config) = state.scheduled_writes.as_ref() else {
                        delegate = true;
                        return Ok(String::new());
                    };
                    let writer = onboarding_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                    onboarding_reminder = onboarding_write::prepare_reminder(
                        writer.transaction().await?, policy, config, (user.id, user.realm_id), delay,
                        (&state.locales, language),
                    ).await?;
                    if onboarding_reminder.is_none() {
                        delegate = true;
                        return Ok(String::new());
                    }
                }
            }
            if let Some(WriteOperation::RegisterEvents(input)) = write
                && !input.supported(&database, user.id, user.realm_id).await?
            {
                delegate = true;
                return Ok(String::new());
            }
            if !attachment_url && !billing_redirect {
                // The browser dispatcher checks the quota before account state and activity.
                state.limit(user.id, &user.rate_limits, &mut rate_limit).await?;
            }
            if user.realm_deactivated {
                return Err(ApiError::DeactivatedRealm);
            }
            if !user.active {
                return Err(ApiError::DeactivatedUser);
            }
            if user.subdomain != subdomain {
                return Err(ApiError::BadRequest(
                    "Account is not associated with this subdomain",
                ));
            }
            if user.bot_type == Some(INCOMING_WEBHOOK_BOT) {
                return Err(ApiError::BadRequest(
                    "Webhook bots can only access webhooks",
                ));
            }
            let client = if request_client.starts_with("Zulip") {
                &request_client
            } else {
                "website"
            };
            let client_id = if matches!(write, Some(WriteOperation::UpdatePresence(_))) {
                // Django's JSON presence endpoint records input intervals separately.
                Some(super::activity::resolve_client(&database, client).await?)
            } else {
                state
                    .record_activity(&database, user.id, activity_name, client)
                    .await?
            };
            if billing_redirect {
                state.limit(user.id, &user.rate_limits, &mut rate_limit).await?;
            }
            (database, user.id, user.realm_id, user.is_bot, client_id)
        } else {
            if matches!(endpoint, Endpoint::FetchMessages)
                && write.is_none()
                && !headers.contains_key(header::AUTHORIZATION)
                && state.directory_rehearsal.as_ref().is_some_and(|policy| policy.server_public_streams)
            {
                let subdomain = subdomain(&headers, &state.external_host).ok_or(ApiError::InvalidHost)?;
                if let Some(response) = state.prepare_public_message_fetch(&subdomain, &request_client, uri.query()).await? {
                    return Ok(response);
                }
            }
            let (database, user) = state.authenticate(&headers).await?;
            if let Some(WriteOperation::WriteOwnSubscription(change)) = write {
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                let limit = state.own_subscription_write_limit.expect("subscription writers configured");
                let profile = state.directory_rehearsal.as_ref().map(|directory| &directory.presentation);
                prepared_own_subscription = change.prepare(writer.transaction().await?, user.realm_id, user.id, limit, profile)
                    .await.map_err(ApiError::database_unavailable)?;
                if prepared_own_subscription.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::WriteApiKey(target)) = write {
                let manifest = state.api_key_cache_manifest.as_ref().expect("API key cache configured");
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_api_key = Some(target.prepare(writer.transaction().await?, user.id, user.realm_id, manifest, state.native_events.is_some()).await?);
                if matches!(prepared_api_key, Some(api_key_write::Preparation::Delegate)) {
                    if state.native_events.is_some() {
                        return Err(ApiError::RestrictedTargetUser);
                    }
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::WriteGroupSubgroups(change)) = write {
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_group_subgroups = change.prepare(writer.transaction().await?, user.id, user.realm_id).await?;
                if prepared_group_subgroups.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::WriteGroupDeactivate(group)) = write {
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_group_deactivate = group_deactivate_write::Prepared::prepare(writer.transaction().await?, user.id, user.realm_id, group).await?;
                if prepared_group_deactivate.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::WriteUserName(change)) = write {
                let cache = state.user_name_cache.as_ref().expect("user name cache is configured");
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_user_name = change.prepare(writer.transaction().await?, user.id, user.realm_id, cache).await?;
                if prepared_user_name.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::UploadAvatar(input)) = write {
                let policy = state.own_profile_rehearsal.as_deref().expect("avatar presentation is configured");
                let config = state.avatar_upload.as_ref().expect("avatar uploads are configured");
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_avatar_upload = input.prepare(writer.transaction().await?, user.id, user.realm_id, policy, state.avatar_changes_disabled, Arc::clone(&config.storage)).await?;
                if prepared_avatar_upload.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::ResetAvatar) = write {
                let policy = state.own_profile_rehearsal.as_deref().expect("avatar presentation is configured");
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_avatar_reset = avatar_reset::prepare(writer.transaction().await?, user.id, user.realm_id, policy, state.avatar_changes_disabled, state.generated_avatars.as_deref()).await.map_err(ApiError::database_unavailable)?;
                if prepared_avatar_reset.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::DeactivateUser(target)) = write {
                let manifest = state.user_deactivation_cache.as_ref().expect("user deactivation cache is configured");
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_user_deactivation = user_deactivate::prepare(writer.transaction().await?, user.id, user.realm_id, target, manifest).await?;
                if prepared_user_deactivation.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::ReactivateUser(target)) = write {
                let manifest = state.user_reactivation_cache.as_ref().expect("user reactivation cache is configured");
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_user_reactivation = user_reactivate::prepare(writer.transaction().await?, user.id, user.realm_id, target, manifest).await?;
                if prepared_user_reactivation.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::WriteBotSettings(change)) = write {
                let manifest = state.bot_settings_cache.as_ref().expect("bot settings cache is configured");
                let avatars = state.own_profile_rehearsal.as_deref().expect("bot settings require avatar presentation");
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_bot_settings = change.prepare(writer.transaction().await?, user.id, user.realm_id, manifest, avatars).await?;
                if prepared_bot_settings.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::WriteRealmSettings(change)) = write {
                let manifest = state.realm_settings_cache.as_ref().expect("realm settings cache is configured");
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_realm_settings = change.prepare(
                    writer.transaction().await?, user.id, user.realm_id, manifest, state.video_call_policy.as_deref(),
                ).await?;
                if prepared_realm_settings.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::WriteRealmAsset(change)) = write {
                let manifest = state.realm_asset_cache.as_ref().expect("realm asset cache is configured");
                let policy = state.realm_asset_policy.as_deref().expect("realm asset policy is configured");
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_realm_asset = change.prepare(writer.transaction().await?, user.id, user.realm_id, policy, manifest).await?;
                if prepared_realm_asset.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::UploadAttachment(input)) = write {
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_attachment_upload = input.prepare(writer.transaction().await?, user.id, user.realm_id).await?;
                if prepared_attachment_upload.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::DeleteAttachment(id)) = write {
                let root = state.attachment_storage.as_ref().expect("local attachment storage is configured");
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_attachment_delete = attachment_delete::prepare(
                    writer.transaction().await?, user.id, user.realm_id, id, Arc::clone(root), native_attachments,
                ).await?;
                if prepared_attachment_delete.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::DeleteRealmExport(id)) = write {
                let Some(origin) = state.local_export_origins.get(&user.realm_id) else {
                    delegate = true;
                    return Ok(String::new());
                };
                let root = state.local_export_storage.as_ref().expect("local export storage is configured");
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_export_delete = realm_export_delete::prepare(writer.transaction().await?, user.id, user.realm_id, id, origin, Arc::clone(root)).await?;
                if prepared_export_delete.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::WriteRealmExport(change)) = write {
                let Some(origin) = state.local_export_origins.get(&user.realm_id) else {
                    delegate = true;
                    return Ok(String::new());
                };
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_realm_export = change.prepare(writer.transaction().await?, user.id, user.realm_id, origin).await?;
                if prepared_realm_export.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::WriteChannelMutation(change)) = write {
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_channel_mutation = change.prepare(writer.transaction().await?, user.id, user.realm_id).await?;
                if prepared_channel_mutation.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::WriteChannelCreate(change)) = write {
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_channel_create = change.prepare(writer.transaction().await?, user.id, user.realm_id).await.map_err(ApiError::database_unavailable)?;
                if prepared_channel_create.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::WriteGroupCreate(change)) = write {
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_group_create = change.prepare(writer.transaction().await?, user.id, user.realm_id).await?;
                if prepared_group_create.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::WriteGroupMembership(change)) = write {
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_group_membership = change.prepare(writer.transaction().await?, user.id, user.realm_id).await?;
                if prepared_group_membership.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::WriteGroupMetadata(change)) = write {
                let writer = group_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_group_metadata = change.prepare(writer.transaction().await?, user.id, user.realm_id).await.map_err(ApiError::database_unavailable)?;
                if prepared_group_metadata.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if let Some(WriteOperation::WritePushRegistration(change)) = write {
                if user.is_bot {
                    delegate = true;
                    return Ok(String::new());
                }
                let writer = registration_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_push_registration = change.prepare(writer.transaction().await?, user.id).await?;
                if prepared_push_registration.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if user.is_bot && matches!(write, Some(WriteOperation::WritePushToken(_))) {
                delegate = true;
                return Ok(String::new());
            }
            if matches!(write, Some(WriteOperation::RealmUserDefaults(_)))
                && !realm_user_defaults_write::eligible(&database, user.id, user.realm_id).await?
            {
                delegate = true;
                return Ok(String::new());
            }
            if let Some(WriteOperation::WriteMessageInteraction(change)) = write {
                let writer = interaction_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_interaction = change.prepare(
                    writer.transaction().await?, user.id, user.realm_id,
                    state.user_status_emoji.as_deref(), state.message_read_mobile_shards.is_some(),
                    state.native_events.is_some(),
                ).await?;
                if matches!(prepared_interaction, message_interaction_write::Preparation::Delegate) {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if let Some(WriteOperation::WriteDefaultChannels(change)) = write {
                let writer = default_channel_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_defaults = change.prepare(writer.transaction().await?, user.id, user.realm_id).await?;
                if prepared_defaults.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if let Some(WriteOperation::WriteMutedUser(change)) = write
                && !change.eligible(database.as_ref(), user.id, user.realm_id).await?
            {
                delegate = true;
                return Ok(String::new());
            }
            if user.is_bot && matches!(write, Some(WriteOperation::UserSettings(_) | WriteOperation::ZCommand(_))) {
                delegate = true;
                return Ok(String::new());
            }
            if matches!(endpoint, Endpoint::RealmExports) {
                let outcome = state.read_realm_exports(&database, user.id, user.realm_id).await?;
                if matches!(outcome, realm_exports::Outcome::Delegate) {
                    delegate = true;
                    return Ok(String::new());
                }
                exports = Some(outcome);
            }
            bots = state.prepare_bot_read(endpoint, &database, user.id, user.realm_id).await?;
            if matches!(bots, Some(bot_reads::Outcome::Delegate)) {
                delegate = true;
                return Ok(String::new());
            }
            if let Some(WriteOperation::WriteMessageNarrowFlags(_, selection)) = write {
                flag_window = state.prepare_message_flags_narrow(selection, user.id, user.realm_id).await?;
                if flag_window.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if matches!(endpoint, Endpoint::FetchMessages) {
                page = state.prepare_message_fetch(user.id, user.realm_id, &request_client, uri.query()).await?;
                if page.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if matches!(endpoint, Endpoint::MessageSummary) {
                let prepared = state.prepare_message_summary(user.id, user.realm_id, uri.query(), language).await?;
                if matches!(prepared, message_summary::Preparation::Delegate) {
                    delegate = true;
                    return Ok(String::new());
                }
                summary = Some(prepared);
            }
            if matches!(endpoint, Endpoint::NarrowMatches) {
                if let Some(selection) = narrow_matches::Selection::from_query(uri.query()) {
                    matches = selection.read(&database, user.id, user.realm_id, &request_client).await?;
                }
                if matches.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if let Endpoint::ChannelEmail(selection) = endpoint {
                let config = state.channel_email.as_ref().expect("channel email configured");
                let writer = email_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                channel_email = selection.prepare(writer.transaction().await?, config, user.id, user.realm_id).await?;
                if channel_email.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if let Endpoint::ReadMessage(selection) = endpoint {
                let avatars = state.own_profile_rehearsal.as_deref().or(state.peer_profile_rehearsal.as_deref());
                let result = selection.read(&database, user.id, user.realm_id, &request_client, avatars).await?;
                if matches!(result, read_message::Outcome::Delegate) {
                    delegate = true;
                    return Ok(String::new());
                }
                message = Some(result);
            }
            if let Endpoint::MessageHistory(id, allow_empty) = endpoint {
                let result = message_history::read(&database, user.id, user.realm_id, id, allow_empty, &request_client, state.native_events.is_some()).await?;
                if matches!(result, message_history::Outcome::Delegate) {
                    delegate = true;
                    return Ok(String::new());
                }
                history = Some(result);
            }
            if let Some(WriteOperation::WriteTopicDelete(topic)) = write {
                let writer = message_content_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_message_delete = topic.prepare(writer.transaction().await?, user.id, user.realm_id).await?;
                if prepared_message_delete.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::WriteMessageDelete(id)) = write {
                let writer = message_content_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_message_delete = message_delete_write::prepare(writer.transaction().await?, user.id, user.realm_id, id).await?;
                if prepared_message_delete.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::WriteMessageContent(change)) = write {
                let config = state.scheduled_writes.as_ref().expect("message content writes configured");
                let writer = message_content_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_message_content = change.prepare(writer.transaction().await?, config, user.id, user.realm_id, native_attachments).await?;
                if matches!(prepared_message_content, message_content_write::Preparation::Delegate) {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if let Some(WriteOperation::SendMessage(input)) = write {
                let config = state.scheduled_writes.as_ref().expect("message sends configured");
                let writer = send_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_send = input.prepare(writer.transaction().await?, config, user.id, user.realm_id).await?;
                if prepared_send.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if let Some(WriteOperation::BotCreate(input)) = write {
                let policy = state.bot_create_policy.as_ref().expect("bot creation configured");
                let writer = create_bot_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                match bot_create::prepare(writer.transaction().await?, (user.id, user.realm_id), input, policy).await? {
                    bot_create::Preparation::Ready(prepared) => prepared_bot_create = Some(prepared),
                    bot_create::Preparation::Reject(message) if state.native_events.is_some() => {
                        return Err(ApiError::BadRequest(message));
                    }
                    _ => {
                        delegate = true;
                        return Ok(String::new());
                    }
                }
            }
            if let Some(WriteOperation::UserCreate(input)) = write {
                let config = state.scheduled_writes.as_ref().expect("account creation configured");
                let policy = state.user_create_policy.as_ref().expect("account creation policy configured");
                let writer = create_user_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_user_create = user_create::prepare(
                    writer.transaction().await?, (user.id, user.realm_id), input, config, policy,
                ).await?;
                if prepared_user_create.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if let Some(WriteOperation::MessageReport(input)) = write {
                let config = state.scheduled_writes.as_ref().expect("message reports configured");
                let bot = config.message_report_bot.as_deref().expect("reporting bot configured");
                let (Ok(writer), Ok(confirmation)) = tokio::join!(
                    state.database.independent_client(), state.database.independent_client(),
                ) else {
                    delegate = true;
                    return Ok(String::new());
                };
                let writer = report_writer.insert(writer);
                let confirmation = confirmation_writer.insert(confirmation);
                prepared_report = message_report::prepare(
                    (writer.transaction().await?, confirmation.transaction().await?), config,
                    bot, (user.id, user.realm_id), input,
                ).await?;
                if prepared_report.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if let Some(WriteOperation::SendWelcomeMessage(text)) = write {
                let config = state.scheduled_writes.as_ref().expect("welcome messages configured");
                let writer = welcome_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_welcome = welcome_message::prepare(writer.transaction().await?, config,
                    (user.id, user.realm_id), text, (&state.locales, language)).await?;
                if prepared_welcome.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if let Some(WriteOperation::RenderMessage(input)) = write {
                message_preview = state.prepare_message_render(user.realm_id, user.id, input).await?;
                if message_preview.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if let Some(WriteOperation::WriteTyping(typing)) = write {
                let limit = state.typing_channel_limit.expect("typing enabled");
                match typing.prepare(&database, user.id, user.realm_id, limit as usize).await? {
                    TypingOutcome::Delegate => {
                        delegate = true;
                        return Ok(String::new());
                    }
                    TypingOutcome::Notify(event, audience) => typing_notice = Some((event, audience)),
                    TypingOutcome::Quiet => {}
                }
            }
            if let Some(WriteOperation::ProfileData(change)) = write {
                let writer = realm_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_profile = change.prepare(writer.transaction().await?, user.id, user.realm_id).await?;
                if prepared_profile.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::UploadEmoji(input)) = write {
                let writer = realm_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                let profile = state.own_profile_rehearsal.as_deref().expect("emoji uploads require the avatar salt");
                let base = state.emoji_url_base.as_deref().expect("emoji URL configured");
                prepared_emoji_upload = input.prepare(writer.transaction().await?, user.id, user.realm_id, &profile.storage_salt, base).await?;
                if prepared_emoji_upload.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::DeactivateEmoji(name)) = write {
                let writer = realm_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_emoji = realm_emoji_write::Removal::prepare(writer.transaction().await?, user.id, user.realm_id, name).await?;
                if prepared_emoji.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::DeactivateRealm(change)) = write {
                let writer = realm_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                let policy = state.realm_deactivate_policy.as_deref().expect("realm deactivation configured");
                let manifest = state.user_deactivation_cache.as_deref().expect("deactivation cache configured");
                prepared_realm_deactivation = change.prepare(writer.transaction().await?, user.id, user.realm_id, policy, manifest, &state.locales).await?;
                if prepared_realm_deactivation.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::CreateEmailInvite(change)) = write {
                let writer = realm_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                let policy = state.invite_resend_policy.as_deref().expect("initial invitations configured");
                let branding = state.invitation_policy.as_deref().expect("initial invitations require branding");
                prepared_invite_create = change.prepare(writer.transaction().await?, user.id, user.realm_id, policy, branding, state.user_create_policy.as_deref()).await?;
                if prepared_invite_create.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::ResendInvite(id)) = write {
                let writer = realm_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                let policy = state.invite_resend_policy.as_deref().expect("invitation resend policy is configured");
                let branding = state.invitation_policy.as_deref().expect("invitation resends require branding");
                prepared_invite_resend = invite_resend::prepare(writer.transaction().await?, user.id, user.realm_id, id, policy, branding, state.user_create_policy.as_deref()).await?;
                if prepared_invite_resend.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::CreateMultiuseInvite(change)) = write {
                let writer = realm_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                let policy = state.invitation_policy.as_deref().expect("multiuse invite writes require branding policy");
                prepared_multiuse_invite = change.prepare(writer.transaction().await?, user.id, user.realm_id, policy, state.native_invitations()).await?;
                if prepared_multiuse_invite.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(WriteOperation::RevokeInvitation(kind, id)) = write {
                let writer = realm_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_invitation = invitation_write::Removal::prepare(writer.transaction().await?, user.id, user.realm_id, kind, id).await?;
                if prepared_invitation.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            } else if let Some(write) = write.filter(|write| write.is_realm_setting()) {
                let writer = realm_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared_realm = prepare_realm_setting(write, writer.transaction().await?, user.id, user.realm_id).await?;
                if prepared_realm.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if let Some(write @ (WriteOperation::ScheduleMessage(_) | WriteOperation::ScheduleReminder(_))) = write {
                let writer = scheduled_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                prepared = prepare_scheduled_operation(write, writer.transaction().await?, user.id, user.realm_id, &state).await?;
                if matches!(prepared, Preparation::Delegate) {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if let Some(attachment) = &attachment {
                let writer = attachment_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                let tx = writer.transaction().await?;
                if let Some(policy) = thumbnail {
                    let readiness = thumbnail_read::prepare(
                        &tx, attachment, user.id, user.realm_id, policy, native_attachments,
                    ).await?;
                    if matches!(readiness, thumbnail_read::Preparation::Delegate) {
                        delegate = true;
                        return Ok(String::new());
                    }
                    thumbnail_ready = Some(readiness);
                } else {
                    match attachment.check_access(&tx, user.id, user.realm_id).await? {
                        attachment_url::Access::Allowed => {},
                        access if native_attachments => {
                            return Err(match access {
                                attachment_url::Access::Missing => ApiError::AttachmentMissing,
                                attachment_url::Access::Forbidden => ApiError::AttachmentForbidden,
                                attachment_url::Access::Allowed => unreachable!(),
                            });
                        }
                        _ => {
                            delegate = true;
                            return Ok(String::new());
                        }
                    }
                }
                prepared_attachment = Some(tx);
            }
            if let Some(WriteOperation::OAuthVideoCall(input)) = write {
                let policy = state.oauth_video_call_policy.as_deref().expect("OAuth video calls configured");
                prepared_oauth = policy.prepare(&database, user.id, user.realm_id, input.provider)
                    .await.map_err(ApiError::database_unavailable)?;
                if prepared_oauth.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if let Some(WriteOperation::E2eeTestPush(input)) = write {
                let bouncer = state.push_test_policy.as_ref().expect("push bouncer configured");
                prepared_e2ee_push = push_e2ee_test::prepare(&database, bouncer, input, user.id, user.realm_id).await?;
                if prepared_e2ee_push.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if let Some(WriteOperation::TestPush(input)) = write {
                let policy = state.push_test_policy.as_ref().expect("push bouncer configured");
                prepared_push = policy.prepare(&database, (user.id, user.realm_id), input).await?;
                if prepared_push.is_none() {
                    delegate = true;
                    return Ok(String::new());
                }
            }
            if let Some(WriteOperation::OnboardingWrite(input)) = write {
                let policy = state.onboarding_write_policy.as_ref().expect("onboarding configured");
                if user.is_bot || !policy.contains(&input.step) {
                    delegate = true;
                    return Ok(String::new());
                }
                if let Some(delay) = input.delay {
                    let Some(config) = state.scheduled_writes.as_ref() else {
                        delegate = true;
                        return Ok(String::new());
                    };
                    let writer = onboarding_writer.insert(state.database.writer().await.map_err(ApiError::database_unavailable)?);
                    onboarding_reminder = onboarding_write::prepare_reminder(
                        writer.transaction().await?, policy, config, (user.id, user.realm_id), delay,
                        (&state.locales, language),
                    ).await?;
                    if onboarding_reminder.is_none() {
                        delegate = true;
                        return Ok(String::new());
                    }
                }
            }
            if let Some(WriteOperation::RegisterEvents(input)) = write
                && !input.supported(&database, user.id, user.realm_id).await?
            {
                delegate = true;
                return Ok(String::new());
            }
            let client = &request_client;
            // Basic Auth records activity before the quota check.
            let client_id = state
                .record_activity(&database, user.id, activity_name, client)
                .await?;
            if !attachment_url && !state.rate_limiter.as_ref().is_some_and(|limiter| {
                limiter.exempts_internal_client(
                    client,
                    peer.map(|Extension(ConnectInfo(address))| address.ip()),
                    &headers,
                )
            }) {
                state
                    .limit(user.id, &user.rate_limits, &mut rate_limit)
                    .await?;
            }
            (database, user.id, user.realm_id, user.is_bot, client_id)
        };
        if let (Some(attachment), Some(tx)) = (attachment, prepared_attachment) {
            if let Some(readiness) = thumbnail_ready {
                let ready = match readiness {
                    thumbnail_read::Preparation::Ready(ready) => ready,
                    thumbnail_read::Preparation::InvalidAttachment => {
                        tx.commit().await?;
                        return Err(ApiError::BadRequest("Invalid attachment"));
                    }
                    thumbnail_read::Preparation::Delegate => unreachable!("delegated before accounting"),
                };
                let form = Form::from_query(uri.query()).map_err(ApiError::Form)?;
                let extra = ignored_parameters(&form, &["client"]);
                tx.commit().await?;
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\",\"has_thumbnail\":{ready}{extra}}}\n"));
            }
            let sessions = state.sessions.as_deref().expect("upload signing is configured");
            let url = attachment.sign(sessions, SystemTime::now()).ok_or(ApiError::DatabaseUnavailable)?;
            tx.commit().await?;
            let url = serde_json::to_string(&url).expect("signed upload URL serializes");
            return Ok(format!("{{\"result\":\"success\",\"msg\":\"\",\"url\":{url}}}\n"));
        }
        if let Some(bots) = bots {
            use bot_reads::Outcome;
            let fields = match bots {
                Outcome::List(rows) => {
                    let rows = serde_json::to_string(&rows).expect("owned bots serialize");
                    format!("\"bots\":{rows}")
                }
                Outcome::Key(key) => {
                    let form = Form::from_query(uri.query()).map_err(ApiError::Form)?;
                    let extra = ignored_parameters(&form, &["client"]);
                    let key = serde_json::to_string(&key).expect("API key serializes");
                    format!("\"api_key\":{key}{extra}")
                }
                rejected => return Err(bot_access_error(rejected)),
            };
            return Ok(format!("{{\"result\":\"success\",\"msg\":\"\",{fields}}}\n"));
        }
        if let Some(prepared) = channel_email {
            let email = prepared.email().await?.ok_or(ApiError::DatabaseUnavailable)?;
            let form = Form::from_query(uri.query()).map_err(ApiError::Form)?;
            let extra = ignored_parameters(&form, channel_email::FIELDS);
            let email = serde_json::to_string(&email).expect("channel email serializes");
            return Ok(format!("{{\"result\":\"success\",\"msg\":\"\",\"email\":{email}{extra}}}\n"));
        }
        if let Some(page) = page {
            return message_page_response(page, uri.query());
        }
        if let Some(prepared) = summary {
            let (selection, messages) = match prepared {
                message_summary::Preparation::Request(selection, messages) => (selection, messages),
                message_summary::Preparation::Reject(message) => return Err(ApiError::BadRequest(message)),
                message_summary::Preparation::Delegate => unreachable!("delegated before contacting provider"),
            };
            let policy = state.message_summary.as_ref().expect("message summary configured");
            // A disconnected poll must not lose credits for an accepted provider call.
            let content = tokio::spawn({
                let policy = Arc::clone(policy);
                async move {
                    let completion = policy.complete(&selection, messages).await.ok_or(ApiError::MessageSummaryFailed)?;
                    message_summary::record_credits(&database, user_id, realm_id, completion.credits).await?;
                    completion.content.ok_or(ApiError::MessageSummaryFailed)
                }
            }).await.map_err(|_| ApiError::MessageSummaryFailed)??;
            let rendered = if policy.uses_native_renderer() {
                state.render_native_summary(user_id, realm_id, &content).await?
            } else {
                policy.render(realm_id, content).await.ok_or(ApiError::MessageSummaryFailed)?
            };
            let form = Form::from_query(uri.query()).map_err(ApiError::Form)?;
            let extra = ignored_parameters(&form, message_summary::FIELDS);
            let rendered = serde_json::to_string(&rendered).expect("message summary serializes");
            return Ok(format!("{{\"result\":\"success\",\"msg\":\"\",\"summary\":{rendered}{extra}}}\n"));
        }
        if let Some(messages) = matches {
            let form = Form::from_query(uri.query()).map_err(ApiError::Form)?;
            let extra = ignored_parameters(&form, narrow_matches::FIELDS);
            let messages = serde_json::to_string(&messages).expect("message matches serialize");
            return Ok(format!("{{\"result\":\"success\",\"msg\":\"\",\"messages\":{messages}{extra}}}\n"));
        }
        if let Some(message) = message {
            let payload = match message {
                read_message::Outcome::Present(payload) => payload,
                read_message::Outcome::Missing => return Err(ApiError::InvalidMessage),
                read_message::Outcome::Delegate => unreachable!("delegated before accounting"),
            };
            let form = Form::from_query(uri.query()).map_err(ApiError::Form)?;
            let extra = ignored_parameters(&form, read_message::FIELDS);
            let payload = serde_json::to_string(&payload).expect("message serializes");
            let fields = &payload[1..payload.len() - 1];
            return Ok(format!("{{\"result\":\"success\",\"msg\":\"\",{fields}{extra}}}\n"));
        }
        if let Some(history) = history {
            let entries = match history {
                message_history::Outcome::History(entries) => entries,
                message_history::Outcome::Disabled => return Err(ApiError::MessageHistoryDisabled),
                message_history::Outcome::Missing => return Err(ApiError::InvalidMessage),
                message_history::Outcome::Delegate => unreachable!("delegated before accounting"),
            };
            let form = Form::from_query(uri.query()).map_err(ApiError::Form)?;
            let entries = serde_json::to_string(&entries).expect("history serializes");
            let extra = ignored_parameters(&form, &[message_history::EMPTY_TOPIC, "client"]);
            return Ok(format!("{{\"result\":\"success\",\"msg\":\"\",\"message_history\":{entries}{extra}}}\n"));
        }
        if matches!(endpoint, Endpoint::BigBlueButtonLink) {
            let signer = state.sessions.as_deref().expect("BigBlueButton requires a Django signing key");
            let form = Form::from_query(uri.query()).map_err(ApiError::Form)?;
            let meeting = bigbluebutton_link::Meeting::from_form(&form).expect("BigBlueButton parameters validated");
            let url = serde_json::json!(meeting.join_url(user_id, signer));
            let extra = ignored_parameters(&form, bigbluebutton_link::FIELDS);
            return Ok(format!("{{\"result\":\"success\",\"msg\":\"\",\"url\":{url}{extra}}}\n"));
        }
        if let Some(exports) = exports {
            return match exports {
                realm_exports::Outcome::Exports(exports) => Ok(format!(
                    "{{\"result\":\"success\",\"msg\":\"\",\"exports\":{}}}\n",
                    serde_json::to_string(&exports).expect("realm exports can serialize"),
                )),
                realm_exports::Outcome::NotAdministrator => Err(ApiError::AdministratorRequired),
                realm_exports::Outcome::Delegate => unreachable!("delegation precedes accounting"),
            };
        }
        if matches!(endpoint, Endpoint::BotStorage) && !is_bot {
            return Err(ApiError::BotRequired);
        }
        if let (Some(write), Some(form)) = (write, form) {
            if let WriteOperation::RegisterEvents(input) = write {
                let policy = state.event_register_policy.as_ref().expect("event registration configured");
                let client = if browser && !request_client.starts_with("Zulip") { "website" } else { &request_client };
                let fields = input.register(&database, policy, (user_id, realm_id), client).await.map_err(|error| {
                    eprintln!("Tornado event registration failed for {user_id}: {error}");
                    ApiError::BadRequest("Could not allocate event queue")
                })?;
                let data = serde_json::to_string(&fields).expect("registration state serializes");
                let fields = &data[1..data.len() - 1];
                let extra = ignored_parameters(&form, event_register::FIELDS);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\",{fields}{extra}}}\n"));
            }
            if let (WriteOperation::OAuthVideoCall(input), Some(prepared)) = (write, prepared_oauth) {
                let provider = input.provider;
                let auth = match prepared {
                    oauth_video_call::Preparation::Error(error) => return Err(ApiError::OAuthVideoCall(provider, error)),
                    oauth_video_call::Preparation::Call(auth) => auth,
                };
                let url = match auth.call(input, &database).await {
                    Ok(url) => url,
                    Err(oauth_video_call::Failure::InvalidToken) => {
                        let policy = state.oauth_video_call_policy.as_ref().expect("OAuth video calls configured");
                        let activity = state.activity.as_ref().expect("OAuth video calls require RabbitMQ");
                        let mut writer = state.database.writer().await.map_err(ApiError::database_unavailable)?;
                        let tx = writer.transaction().await?;
                        if let Some((cache, event)) = auth.invalidate(&tx, (user_id, realm_id), provider).await? {
                            let queues = activity.notification_queues(realm_id, &[user_id]).await.ok_or(ApiError::NotificationUnavailable)?;
                            policy.manifest.invalidate(&cache).await.map_err(ApiError::database_unavailable)?;
                            tx.commit().await?;
                            let cache_result = policy.manifest.invalidate(&cache).await;
                            activity.notify_queues(queues, event).await.map_err(|_| ApiError::NotificationUnavailable)?;
                            cache_result.map_err(ApiError::database_unavailable)?;
                        }
                        return Err(ApiError::OAuthVideoCall(provider, oauth_video_call::Failure::InvalidToken));
                    }
                    Err(error) => return Err(ApiError::OAuthVideoCall(provider, error)),
                };
                let url = serde_json::to_string(&url).expect("video call URL serializes");
                let extra = ignored_parameters(&form, input.fields());
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\",\"url\":{url}{extra}}}\n"));
            }
            if let WriteOperation::CreateVideoCall(provider, input) = write {
                let policy = state.video_call_policy.as_deref().expect("video call creation configured");
                let profile: Option<(String, String)> = if matches!(provider, video_call_create::Provider::ConstructorGroups) {
                    let row = database.query_one(
                        "SELECT full_name, delivery_email FROM zulip.zerver_userprofile WHERE id=$1 AND realm_id=$2 AND is_active",
                        &[&user_id, &realm_id],
                    ).await?;
                    Some((row.try_get(0)?, row.try_get(1)?))
                } else {
                    None
                };
                let profile = profile.as_ref().map(|(name, email)| (name.as_str(), email.as_str()));
                let call = policy.call(input, (user_id, realm_id), profile, (&state.locales, language))
                    .map_err(|why| ApiError::VideoCall(provider, why))?;
                let url = call.run().await.map_err(|why| ApiError::VideoCall(provider, why))?;
                let url = serde_json::to_string(&url).expect("video URL serializes");
                let extra = ignored_parameters(&form, input.fields());
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\",\"url\":{url}{extra}}}\n"));
            }
            if let Some(prepared) = prepared_user_name {
                if let Some((cache, recipients, event)) = prepared.update {
                    let manifest = state.user_name_cache.as_ref().expect("user name cache is configured");
                    commit_profile_update(&state, prepared.transaction, manifest, &cache, realm_id, &recipients, event).await?;
                } else {
                    prepared.transaction.commit().await?;
                }
                let extra = ignored_parameters(&form, user_name_write::FIELDS);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{extra}}}\n"));
            }
            if let Some(prepared) = prepared_avatar_upload {
                let activity = state.activity.as_ref().expect("avatar uploads require RabbitMQ");
                let manifest = state.avatar_upload_cache.as_ref().expect("avatar upload cache is configured");
                let config = state.avatar_upload.as_ref().expect("avatar uploads are configured");
                let queues = activity.notification_queues(realm_id, &prepared.recipients)
                    .await.ok_or(ApiError::NotificationUnavailable)?;
                manifest.invalidate(&prepared.cache).await.map_err(ApiError::database_unavailable)?;
                prepared.images.save(Arc::clone(&config.storage), &prepared.relative)
                    .await.map_err(ApiError::database_unavailable)?;
                prepared.transaction.commit().await?;
                manifest.invalidate(&prepared.cache).await.map_err(ApiError::database_unavailable)?;
                activity.notify_queues(queues, prepared.event).await.map_err(|error| {
                    eprintln!("Could not confirm avatar upload for realm {realm_id}: {error}");
                    ApiError::NotificationUnavailable
                })?;
                let url = serde_json::json!(prepared.url);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\",\"avatar_url\":{url}}}\n"));
            }
            if let Some(prepared) = prepared_avatar_reset {
                if let Some(update) = prepared.update {
                    let manifest = state.avatar_reset_cache.as_ref().expect("avatar reset cache is configured");
                    commit_profile_update(&state, prepared.transaction, manifest, &update.cache, realm_id, &update.recipients, update.event).await?;
                } else {
                    prepared.transaction.commit().await?;
                }
                let url = serde_json::to_string(&prepared.url).expect("avatar URL serializes");
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\",\"avatar_url\":{url}}}\n"));
            }
            if let Some(prepared) = prepared_user_deactivation {
                let activity = state.activity.as_ref().expect("user deactivation requires RabbitMQ");
                let manifest = state.user_deactivation_cache.as_ref().expect("user deactivation cache is configured");
                let signed = state.sessions.as_deref().expect("user deactivation requires signed session decoding");
                let mut notifications = Vec::new();
                for (recipients, event) in prepared.events {
                    if recipients.is_empty() {
                        continue;
                    }
                    let queues = activity.notification_queues(realm_id, &recipients)
                        .await.ok_or(ApiError::NotificationUnavailable)?;
                    notifications.push((queues, event));
                }
                let database = state.database.independent_client().await.map_err(ApiError::database_unavailable)?;
                manifest.invalidate(&prepared.cache).await.map_err(ApiError::database_unavailable)?;
                prepared.transaction.commit().await?;
                manifest.invalidate(&prepared.cache).await.map_err(ApiError::database_unavailable)?;
                user_deactivate::delete_sessions(&database, signed, manifest, &std::collections::HashSet::from([prepared.id]), state.user_deactivation_session_cache_prefix.as_deref())
                    .await.map_err(ApiError::database_unavailable)?;
                for (queues, event) in notifications {
                    activity.notify_queues(queues, event).await.map_err(|error| {
                        eprintln!("Could not confirm account deactivation for realm {realm_id}: {error}");
                        ApiError::NotificationUnavailable
                    })?;
                }
                return Ok("{\"result\":\"success\",\"msg\":\"\"}\n".to_owned());
            }
            if let Some(prepared) = prepared_user_reactivation {
                let activity = state.activity.as_ref().expect("user reactivation requires RabbitMQ");
                let manifest = state.user_reactivation_cache.as_ref().expect("user reactivation cache is configured");
                let mut notifications = Vec::new();
                for (recipients, event) in prepared.events {
                    if recipients.is_empty() {
                        continue;
                    }
                    let queues = activity.notification_queues(realm_id, &recipients)
                        .await.ok_or(ApiError::NotificationUnavailable)?;
                    notifications.push((queues, event));
                }
                manifest.invalidate(&prepared.cache).await.map_err(ApiError::database_unavailable)?;
                prepared.transaction.commit().await?;
                manifest.invalidate(&prepared.cache).await.map_err(ApiError::database_unavailable)?;
                for (queues, event) in notifications {
                    activity.notify_queues(queues, event).await.map_err(|error| {
                        eprintln!("Could not confirm user reactivation for realm {realm_id}: {error}");
                        ApiError::NotificationUnavailable
                    })?;
                }
                return Ok("{\"result\":\"success\",\"msg\":\"\"}\n".to_owned());
            }
            if let Some(prepared) = prepared_bot_settings {
                if prepared.events.is_empty() {
                    prepared.transaction.commit().await?;
                } else {
                    let activity = state.activity.as_ref().expect("bot settings writes require RabbitMQ");
                    let manifest = state.bot_settings_cache.as_ref().expect("bot settings cache is configured");
                    let mut notifications = Vec::new();
                    for (recipients, event) in prepared.events {
                        if recipients.is_empty() {
                            continue;
                        }
                        let queues = activity.notification_queues(realm_id, &recipients)
                            .await.ok_or(ApiError::NotificationUnavailable)?;
                        notifications.push((queues, event));
                    }
                    manifest.invalidate(&prepared.cache).await.map_err(ApiError::database_unavailable)?;
                    prepared.transaction.commit().await?;
                    manifest.invalidate(&prepared.cache).await.map_err(ApiError::database_unavailable)?;
                    for (queues, event) in notifications {
                        activity.notify_queues(queues, event).await.map_err(|error| {
                            eprintln!("Could not confirm bot settings change for realm {realm_id}: {error}");
                            ApiError::NotificationUnavailable
                        })?;
                    }
                }
                return Ok(format!("{}\n", prepared.response));
            }
            if let Some(mut prepared) = prepared_realm_settings {
                if prepared.events.is_empty() {
                    prepared.transaction.commit().await?;
                } else {
                    let activity = state.activity.as_ref().expect("realm settings writes require RabbitMQ");
                    let manifest = state.realm_settings_cache.as_ref().expect("realm settings cache is configured");
                    let mut notices = Vec::with_capacity(prepared.events.len());
                    for (recipients, event) in prepared.events {
                        let queues = activity.notification_queues(realm_id, &recipients)
                            .await.ok_or(ApiError::NotificationUnavailable)?;
                        notices.push((queues, event));
                    }
                    manifest.invalidate(&prepared.cache).await.map_err(ApiError::database_unavailable)?;
                    prepared.transaction.commit().await?;
                    manifest.invalidate(&prepared.cache).await.map_err(ApiError::database_unavailable)?;
                    for (queues, event) in notices {
                        activity.notify_queues(queues, event).await.map_err(|error| {
                            eprintln!("Could not confirm realm settings change for realm {realm_id}: {error}");
                            ApiError::NotificationUnavailable
                        })?;
                    }
                }
                prepared.changed.insert("result".to_owned(), serde_json::json!("success"));
                prepared.changed.insert("msg".to_owned(), serde_json::json!(""));
                return Ok(format!("{}\n", serde_json::Value::Object(prepared.changed)));
            }
            if let Some(prepared) = prepared_realm_asset {
                let activity = state.activity.as_ref().expect("realm asset writes require RabbitMQ");
                let manifest = state.realm_asset_cache.as_ref().expect("realm asset cache is configured");
                let queues = activity.notification_queues(realm_id, &prepared.recipients)
                    .await.ok_or(ApiError::NotificationUnavailable)?;
                manifest.invalidate(&prepared.cache).await.map_err(ApiError::database_unavailable)?;
                if let Some(images) = prepared.images {
                    let config = state.realm_asset_upload.as_ref().expect("realm asset upload storage configured");
                    images.save(Arc::clone(&config.storage)).await.map_err(ApiError::database_unavailable)?;
                }
                prepared.transaction.commit().await?;
                manifest.invalidate(&prepared.cache).await.map_err(ApiError::database_unavailable)?;
                activity.notify_queues(queues, prepared.event).await.map_err(|error| {
                    eprintln!("Could not confirm realm asset change for realm {realm_id}: {error}");
                    ApiError::NotificationUnavailable
                })?;
                let extra = if let Some(url) = prepared.icon_url {
                    let url = serde_json::to_string(&url).expect("icon URL serializes");
                    format!(",\"icon_url\":{url}")
                } else {
                    ignored_parameters(&form, realm_asset_write::LOGO_FIELDS)
                };
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{extra}}}\n"));
            }
            if let Some(prepared) = prepared_attachment_upload {
                let WriteOperation::UploadAttachment(input) = write else {
                    unreachable!("prepared attachment upload requires a file");
                };
                let activity = state.activity.as_ref().expect("attachment uploads require RabbitMQ");
                let config = state.attachment_upload.as_ref().expect("attachment uploads are configured");
                let queue = activity.notification_queue(realm_id, user_id)
                    .await.ok_or(ApiError::NotificationUnavailable)?;
                config.storage.invalidate(realm_id).await.map_err(ApiError::database_unavailable)?;
                input.save(Arc::clone(&config.storage), &prepared.path_id).await.map_err(ApiError::database_unavailable)?;
                prepared.transaction.commit().await?;
                config.storage.invalidate(realm_id).await.map_err(ApiError::database_unavailable)?;
                activity.enqueue_thumbnails(prepared.thumbnail.as_slice()).await.map_err(|error| {
                    eprintln!("Could not enqueue attachment thumbnail for realm {realm_id}: {error}");
                    ApiError::NotificationUnavailable
                })?;
                activity.notify_user(queue, user_id, prepared.event).await.map_err(|error| {
                    eprintln!("Could not confirm attachment upload for realm {realm_id}: {error}");
                    ApiError::NotificationUnavailable
                })?;
                let url = format!("/user_uploads/{}", prepared.path_id);
                return Ok(serde_json::json!({"result":"success", "msg":"", "url":url, "uri":url, "filename":input.filename()}).to_string());
            }
            if let Some(prepared) = prepared_attachment_delete {
                let activity = state.activity.as_ref().expect("attachment deletion requires RabbitMQ");
                let root = state.attachment_storage.as_ref().expect("local attachment storage is configured");
                let queue = activity.notification_queue(realm_id, user_id)
                    .await.ok_or(ApiError::NotificationUnavailable)?;
                root.invalidate(realm_id).await.map_err(ApiError::database_unavailable)?;
                tokio::task::spawn_blocking(move || {
                    for thumbnail in prepared.thumbnails {
                        thumbnail.remove()?;
                    }
                    prepared.file.remove()?;
                    prepared.metadata.remove()
                }).await.map_err(ApiError::database_unavailable)?
                    .map_err(|error| {
                        eprintln!("Could not delete the local attachment: {error}");
                        ApiError::BadRequest("An error occurred while deleting the attachment. Please try again later.")
                    })?;
                prepared.transaction.commit().await?;
                root.invalidate(realm_id).await.map_err(ApiError::database_unavailable)?;
                activity.notify_user(queue, user_id, prepared.event).await.map_err(|error| {
                    eprintln!("Could not confirm attachment deletion for realm {realm_id}: {error}");
                    ApiError::NotificationUnavailable
                })?;
                return Ok("{\"result\":\"success\",\"msg\":\"\"}\n".to_owned());
            }
            if let Some(prepared) = prepared_export_delete {
                let activity = state.activity.as_ref().expect("realm export writes require RabbitMQ");
                let queues = activity.notification_queues(realm_id, &prepared.recipients)
                    .await.ok_or(ApiError::NotificationUnavailable)?;
                tokio::task::spawn_blocking(move || prepared.file.remove()).await
                    .map_err(ApiError::database_unavailable)?
                    .map_err(ApiError::database_unavailable)?;
                prepared.transaction.commit().await?;
                activity.notify_queues(queues, prepared.event).await.map_err(|error| {
                    eprintln!("Could not confirm realm export deletion for realm {realm_id}: {error}");
                    ApiError::NotificationUnavailable
                })?;
                return Ok("{\"result\":\"success\",\"msg\":\"\"}\n".to_owned());
            }
            if let Some(prepared) = prepared_realm_export {
                let activity = state.activity.as_ref().expect("realm export requests require RabbitMQ");
                let queue = state.realm_export_queue.expect("realm export queue is configured");
                let queues = activity.notification_queues(realm_id, &prepared.recipients)
                    .await.ok_or(ApiError::NotificationUnavailable)?;
                prepared.transaction.commit().await?;
                activity.notify_queues(queues, prepared.event).await.map_err(|error| {
                    eprintln!("Could not confirm realm export event for realm {realm_id}: {error}");
                    ApiError::NotificationUnavailable
                })?;
                activity.publish(queue, serde_json::json!({"type":"realm_export", "user_profile_id":user_id, "realm_export_id":prepared.id})).await.map_err(|error| {
                    eprintln!("Could not confirm realm export job for realm {realm_id}: {error}");
                    ApiError::NotificationUnavailable
                })?;
                let extra = ignored_parameters(&form, realm_export_write::FIELDS);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\",\"id\":{}{extra}}}
", prepared.id));
            }
            if let Some(prepared) = prepared_channel_mutation {
                let WriteOperation::WriteChannelMutation(change) = write else {
                    unreachable!("prepared channel mutation requires a write");
                };
                let activity = state.activity.as_ref().expect("channel writes require RabbitMQ");
                let queues = activity.notification_queues(realm_id, &prepared.recipients)
                    .await.ok_or(ApiError::NotificationUnavailable)?;
                let mut icon_url = String::new();
                if let Some(icon) = prepared.icon {
                    let storage = Arc::clone(&state.channel_icon_upload.as_ref()
                        .expect("channel icon storage configured").storage);
                    tokio::task::spawn_blocking(move || storage.create_file(&icon.path, &icon.png))
                        .await.map_err(ApiError::database_unavailable)?
                        .map_err(ApiError::database_unavailable)?;
                    icon_url = format!(",\"icon_url\":{}", serde_json::json!(icon.url));
                }
                prepared.transaction.commit().await?;
                for event in prepared.events {
                    activity.notify_queues(queues.clone(), event).await.map_err(|error| {
                        eprintln!("Could not confirm channel mutation for realm {realm_id}: {error}");
                        ApiError::NotificationUnavailable
                    })?;
                }
                let extra = change.ignored_parameters(&form);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{icon_url}{extra}}}\n"));
            }
            if let Some(prepared) = prepared_channel_create {
                let activity = state.activity.as_ref().expect("channel creation requires RabbitMQ");
                let queues = activity.notification_queues(realm_id, &prepared.recipients)
                    .await.ok_or(ApiError::NotificationUnavailable)?;
                prepared.transaction.commit().await?;
                activity.notify_queues(queues, prepared.event).await.map_err(|error| {
                    eprintln!("Could not confirm channel creation for realm {realm_id}: {error}");
                    ApiError::NotificationUnavailable
                })?;
                let extra = ignored_parameters(&form, channel_create_write::FIELDS);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\",\"id\":{}{extra}}}\n", prepared.id));
            }
            if let Some(prepared) = prepared_group_create {
                let activity = state.activity.as_ref().expect("group creation requires RabbitMQ");
                let queues = activity.notification_queues(realm_id, &prepared.recipients)
                    .await.ok_or(ApiError::NotificationUnavailable)?;
                prepared.transaction.commit().await?;
                activity.notify_queues(queues, prepared.event).await.map_err(|error| {
                    eprintln!("Could not confirm group creation event for realm {realm_id}: {error}");
                    ApiError::NotificationUnavailable
                })?;
                let id = prepared.id;
                let extra = ignored_parameters(&form, group_create_write::FIELDS);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\",\"group_id\":{id}{extra}}}\n"));
            }
            if let Some(prepared) = prepared_group_deactivate {
                let activity = state.activity.as_ref().expect("group deactivation requires RabbitMQ");
                let queues = activity.notification_queues(realm_id, &prepared.recipients)
                    .await.ok_or(ApiError::NotificationUnavailable)?;
                prepared.transaction.commit().await?;
                for event in prepared.events {
                    activity.notify_queues(queues.clone(), event).await.map_err(|error| {
                        eprintln!("Could not confirm group deactivation event for realm {realm_id}: {error}");
                        ApiError::NotificationUnavailable
                    })?;
                }
                let extra = ignored_parameters(&form, &["client"]);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{extra}}}\n"));
            }
            if let Some(prepared) = prepared_group_subgroups {
                let activity = state.activity.as_ref().expect("subgroup update requires RabbitMQ");
                let queues = activity.notification_queues(realm_id, &prepared.recipients)
                    .await.ok_or(ApiError::NotificationUnavailable)?;
                prepared.transaction.commit().await?;
                activity.notify_queues(queues, prepared.event).await.map_err(|error| {
                    eprintln!("Could not confirm subgroup update event for realm {realm_id}: {error}");
                    ApiError::NotificationUnavailable
                })?;
                let extra = ignored_parameters(&form, group_subgroups_write::FIELDS);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{extra}}}\n"));
            }
            if let Some(prepared) = prepared_group_membership {
                let activity = state.activity.as_ref().expect("group membership writes require RabbitMQ");
                let queues = activity.notification_queues(realm_id, &prepared.recipients)
                    .await.ok_or(ApiError::NotificationUnavailable)?;
                prepared.transaction.commit().await?;
                activity.notify_queues(queues, prepared.event).await.map_err(|error| {
                    eprintln!("Could not confirm group membership event for realm {realm_id}: {error}");
                    ApiError::NotificationUnavailable
                })?;
                let extra = ignored_parameters(&form, group_membership_write::FIELDS);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{extra}}}\n"));
            }
            if let Some(prepared) = prepared_message_delete {
                let activity = state.activity.as_ref().expect("message deletion requires RabbitMQ");
                prepared.transaction.commit().await?;
                for (user, ids) in prepared.push_removals {
                    UserReads::notify_push_removal(activity, user, ids, state.message_delete_mobile_shards).await?;
                }
                for event in prepared.events {
                    activity.notify_event(realm_id, &event.recipients, event.payload).await.map_err(|error| {
                        eprintln!("Could not confirm message deletion event for realm {realm_id}: {error}");
                        ApiError::NotificationUnavailable
                    })?;
                }
                let topic = matches!(write, WriteOperation::WriteTopicDelete(_));
                let extra = ignored_parameters(&form, if topic {
                    &["client", "topic_name"]
                } else {
                    &["client"]
                });
                let complete = if topic {
                    ",\"complete\":true"
                } else {
                    ""
                };
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{complete}{extra}}}\n"));
            }
            if let Some(prepared) = prepared_own_subscription {
                let WriteOperation::WriteOwnSubscription(change) = write else { unreachable!() };
                let activity = state.activity.as_ref().expect("own subscription writes require RabbitMQ");
                prepared.transaction.commit().await?;
                for action in prepared.actions {
                    let published = match action {
                        own_subscription_write::Action::Event { recipients, payload } => activity.notify_event(realm_id, &recipients, payload).await,
                        own_subscription_write::Action::MarkRead(recipient) => {
                            if state.native_events.is_some() {
                                activity.publish_channel_cleanup(super::channel_read_cleanup::Job {
                                    realm: realm_id, user: user_id, recipient,
                                }).await
                            } else {
                                activity.publish("deferred_work", serde_json::json!({
                                    "type": "mark_stream_messages_as_read", "user_profile_id": user_id,
                                    "stream_recipient_ids": [recipient],
                                })).await
                            }
                        }
                    };
                    published.map_err(|error| {
                        eprintln!("Could not confirm subscription notification for realm {realm_id}: {error}");
                        ApiError::NotificationUnavailable
                    })?;
                }
                let extra = ignored_parameters(&form, change.fields());
                let payload = prepared.payload.to_string();
                let fields = &payload[1..payload.len() - 1];
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\",{fields}{extra}}}\n"));
            }
            if let Some(prepared) = prepared_api_key {
                let prepared = match prepared {
                    api_key_write::Preparation::Ready(prepared) => prepared,
                    api_key_write::Preparation::Rejected(rejection) => return Err(bot_access_error(rejection)),
                    api_key_write::Preparation::Delegate => unreachable!("delegated before accounting"),
                };
                let manifest = state.api_key_cache_manifest.as_ref().expect("API key cache configured");
                let cache_error = |error| {
                    eprintln!("Could not invalidate profile cache during API key rotation: {error}");
                    ApiError::UserSettingsCacheUnavailable
                };
                manifest.invalidate(&prepared.cache).await.map_err(cache_error)?;
                prepared.transaction.commit().await?;
                let invalidation = manifest.invalidate(&prepared.cache).await.map_err(cache_error);
                if let Some(user) = prepared.deferred_cleanup_user {
                    let activity = state.activity.as_ref().expect("API key rotation requires RabbitMQ");
                    activity.publish(api_key_write::QUEUE, serde_json::json!({
                        "type": "clear_push_device_tokens", "user_profile_id": user,
                    })).await.map_err(|error| {
                        eprintln!("Could not confirm push cleanup after API key rotation: {error}");
                        ApiError::NotificationUnavailable
                    })?;
                }
                invalidation?;
                let extra = ignored_parameters(&form, &["client"]);
                let api_key = serde_json::to_string(&prepared.api_key).expect("API key is a string");
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\",\"api_key\":{api_key}{extra}}}\n"));
            }
            if let Some(prepared) = prepared_group_metadata {
                let activity = state.activity.as_ref().expect("group metadata writes require RabbitMQ");
                if prepared.events.is_empty() {
                    prepared.transaction.commit().await?;
                } else {
                    let queues = activity.notification_queues(realm_id, &prepared.recipients)
                        .await.ok_or(ApiError::NotificationUnavailable)?;
                    prepared.transaction.commit().await?;
                    for event in prepared.events {
                        activity.notify_queues(queues.clone(), event).await.map_err(|error| {
                            eprintln!("Could not confirm user group event for realm {realm_id}: {error}");
                            ApiError::NotificationUnavailable
                        })?;
                    }
                }
                let extra = ignored_parameters(&form, group_metadata_write::FIELDS);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{extra}}}\n"));
            }
            if let Some(prepared) = prepared_push_registration {
                let activity = state.activity.as_ref().expect("push registration writes require RabbitMQ");
                let queue = if prepared.event.is_some() {
                    Some(activity.notification_queue(realm_id, user_id).await.ok_or(ApiError::NotificationUnavailable)?)
                } else {
                    None
                };
                prepared.transaction.commit().await?;
                if let (Some(queue), Some(event)) = (queue, prepared.event) {
                    activity.notify_user(queue, user_id, event).await.map_err(|error| {
                        eprintln!("Could not confirm push registration event for user {user_id}: {error}");
                        ApiError::NotificationUnavailable
                    })?;
                }
                if let Some(event) = prepared.mobile_event {
                    let shards = state.push_registration_mobile_shards.expect("mobile shards configured");
                    let queue = message_read_write::mobile_queue_name(user_id as u32 % shards, shards);
                    activity.publish(&queue, event).await.map_err(|error| {
                        eprintln!("Could not confirm push registration job for user {user_id}: {error}");
                        ApiError::NotificationUnavailable
                    })?;
                }
                let extra = ignored_parameters(&form, push_registration_write::FIELDS);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{extra}}}\n"));
            }
            if let WriteOperation::WritePushToken(change) = write {
                let mut writer = state.database.writer().await.map_err(ApiError::database_unavailable)?;
                let tx = writer.transaction().await?;
                if !change.apply(&tx, user_id).await? {
                    return Err(ApiError::BadRequest("Token does not exist"));
                }
                tx.commit().await?;
                let extra = ignored_parameters(&form, change.fields());
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{extra}}}\n"));
            }
            if let WriteOperation::WriteDevice(change) = write {
                let mut writer = state.database.writer().await.map_err(ApiError::database_unavailable)?;
                let activity = state.activity.as_ref().expect("device writes require RabbitMQ");
                let tx = writer.transaction().await?;
                let id = change.apply(&tx, user_id).await?.ok_or(ApiError::BadRequest("Invalid `device_id`"))?;
                let queue = activity.notification_queue(realm_id, user_id).await.ok_or(ApiError::NotificationUnavailable)?;
                tx.commit().await?;
                let event = serde_json::json!({"type":"device","op":change.event_operation(),"device_id":id});
                activity.notify_user(queue, user_id, event).await.map_err(|error| {
                    eprintln!("Could not confirm device notification for user {user_id}: {error}");
                    ApiError::NotificationUnavailable
                })?;
                let field = match change {
                    DeviceChange::Register => format!(",\"device_id\":{id}"),
                    DeviceChange::Remove(_) => String::new(),
                };
                let extra = ignored_parameters(&form, change.fields());
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{field}{extra}}}\n"));
            }
            if let WriteOperation::RealmUserDefaults(change) = write {
                let mut writer = state.database.writer().await.map_err(ApiError::database_unavailable)?;
                let activity = state.activity.as_ref().expect("realm defaults require RabbitMQ");
                for setting in &change.settings {
                    let tx = writer.transaction().await?;
                    if let Some(event) = setting.apply(&tx, user_id, realm_id).await? {
                        let recipients: Vec<i32> = tx.query(
                            "SELECT id FROM zulip.zerver_userprofile WHERE realm_id=$1 AND is_active ORDER BY id",
                            &[&realm_id],
                        ).await?.iter().map(|row| row.try_get(0)).collect::<Result<_, tokio_postgres::Error>>()?;
                        let queues = activity.notification_queues(realm_id, &recipients)
                            .await.ok_or(ApiError::NotificationUnavailable)?;
                        tx.commit().await?;
                        activity.notify_queues(queues, event).await.map_err(|error| {
                            eprintln!("Could not confirm default preference notification for realm {realm_id}: {error}");
                            ApiError::NotificationUnavailable
                        })?;
                    } else {
                        tx.commit().await?;
                    }
                }
                let fields: Vec<_> = change.processed().collect();
                let extra = ignored_parameters(&form, &fields);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{extra}}}\n"));
            }
            if let WriteOperation::WriteMessageContent(_) = write {
                let prepared = match prepared_message_content {
                    message_content_write::Preparation::Ready(prepared) => prepared,
                    message_content_write::Preparation::PreviousContentMismatch => {
                        return Err(ApiError::PreviousMessageContentMismatch);
                    }
                    message_content_write::Preparation::Delegate => {
                        unreachable!("delegation precedes recording activity");
                    }
                };
                let cache = state.scheduled_writes.as_ref().and_then(|config| config.send_cache.as_ref())
                    .expect("message content writes require Memcached");
                let activity = state.activity.as_ref().expect("message content writes require RabbitMQ");
                prepared.apply(cache, activity).await.map_err(|error| {
                    eprintln!("Message content update failed for user {user_id}: {error}");
                    ApiError::DatabaseUnavailable
                })?;
                let extra = ignored_parameters(&form, message_content_write::FIELDS);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\",\"detached_uploads\":[]{extra}}}\n"));
            }
            if let (WriteOperation::SessionApiKey(password), Some((email, account, directory, slot))) = (write, pending_reauthentication) {
                let policy = state.password_api_key_policy.as_ref().expect("reauthentication configured");
                let limiter = state.rate_limiter.as_ref().expect("reauthentication requires Redis");
                let authentication = limiter.check_password_authentication(&email, policy.rules()).await
                    .map_err(ApiError::database_unavailable)?;
                let blocked = authentication.retry_after;
                rate_limit = Some(match rate_limit.take() {
                    Some(request) => request.combine(authentication),
                    None => authentication,
                });
                if let Some(seconds) = blocked {
                    return Err(ApiError::RateLimited(seconds));
                }
                let candidate = password.to_owned();
                let hash = account.as_ref().map(|account| account.password_hash.as_str())
                    .or_else(|| policy.missing_account_hash())
                    .expect("LDAP requires the standalone password policy")
                    .to_owned();
                let accepted = tokio::task::spawn_blocking(move || {
                    let _slot = slot;
                    password_api_key::verify(&candidate, &hash)
                }).await.map_err(ApiError::database_unavailable)?;
                let mut fresh = if let (true, Some(account)) = (accepted, account) {
                    policy.session_account(&database, user_id, realm_id).await?
                        .filter(|fresh| fresh.password_hash == account.password_hash && fresh.email == email)
                } else {
                    None
                };
                if fresh.is_none() && let Some(directory) = directory {
                    fresh = directory.authenticate_account(&database, None, realm_id, &email, password).await
                        .map_err(ApiError::database_unavailable)?
                        .map(|(account, _)| account)
                        .filter(|account| account.id == user_id);
                }
                let outcome = if fresh.is_some() { "success" } else { "failed" };
                eprintln!("Session API authentication realm_id={realm_id};user_id={user_id};outcome={outcome}");
                let Some(fresh) = fresh else {
                    return Err(ApiError::BadRequest("Password is incorrect."));
                };
                limiter.clear_password_authentication(&email).await.map_err(ApiError::database_unavailable)?;
                let email = serde_json::to_string(&fresh.email).expect("email serializes");
                let key = serde_json::to_string(&fresh.api_key).expect("API key serializes");
                let extra = ignored_parameters(&form, password_api_key::SESSION_FIELDS);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\",\"api_key\":{key},\"email\":{email}{extra}}}\n"));
            }
            if let Some(prepared) = prepared_bot_create {
                let policy = state.bot_create_policy.as_ref().expect("bot creation configured");
                let activity = state.activity.as_ref().expect("bot creation requires RabbitMQ");
                let bot = prepared.create(policy, activity).await.map_err(|error| {
                    eprintln!("Bot creation failed for actor {user_id}: {error}");
                    ApiError::NotificationUnavailable
                })?;
                let bot = serde_json::to_string(&bot).expect("bot response serializes");
                let extra = ignored_parameters(&form, bot_create::FIELDS);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\",{}{extra}}}\n", &bot[1..bot.len() - 1]));
            }
            if let Some(prepared) = prepared_user_create {
                let config = state.scheduled_writes.as_ref().expect("account creation configured");
                let policy = state.user_create_policy.as_ref().expect("account creation policy configured");
                let activity = state.activity.as_ref().expect("account creation requires RabbitMQ");
                let account = prepared.create(policy, config, activity).await.map_err(|error| {
                    eprintln!("Account creation failed for actor {user_id}: {error}");
                    ApiError::NotificationUnavailable
                })?;
                let target = account.id;
                let extra = ignored_parameters(&form, user_create::FIELDS);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\",\"user_id\":{target}{extra}}}\n"));
            }
            if let Some(prepared) = prepared_report {
                let config = state.scheduled_writes.as_ref().expect("message reports configured");
                let activity = state.activity.as_ref().expect("reports require RabbitMQ");
                prepared.send(config, activity).await.map_err(|error| {
                    eprintln!("Message report failed for {user_id}: {error}");
                    ApiError::NotificationUnavailable
                })?;
                let extra = ignored_parameters(&form, message_report::FIELDS);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{extra}}}\n"));
            }
            if let Some(prepared) = prepared_welcome {
                let config = state.scheduled_writes.as_ref().expect("welcome messages configured");
                let activity = state.activity.as_ref().expect("welcome messages require RabbitMQ");
                let id = prepared.send(config, activity).await.map_err(|error| {
                    eprintln!("Welcome test message failed for {user_id}: {error}");
                    ApiError::NotificationUnavailable
                })?;
                let extra = ignored_parameters(&form, welcome_message::FIELDS);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\",\"message_id\":{id}{extra}}}\n"));
            }
            if let (WriteOperation::SendMessage(input), Some(prepared)) = (write, prepared_send) {
                let cache = state.scheduled_writes.as_ref().and_then(|config| config.send_cache.as_ref())
                    .expect("message send cache configured");
                let activity = state.activity.as_ref().expect("message sends require RabbitMQ");
                let client = if browser && !request_client.starts_with("Zulip") { "website" } else { &request_client };
                let sent = prepared.send(input, (client_id.expect("message send client"), client), cache, activity)
                    .await.map_err(|error| {
                        eprintln!("Message send failed for {user_id}: {error}");
                        ApiError::NotificationUnavailable
                    })?;
                let data = serde_json::to_string(&sent).expect("sent message serializes");
                let fields = &data[1..data.len() - 1];
                let extra = ignored_parameters(&form, input.fields());
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\",{fields}{extra}}}\n"));
            }
            if let WriteOperation::WriteMessageInteraction(change) = write {
                let prepared = match prepared_interaction {
                    message_interaction_write::Preparation::Ready(prepared) => prepared,
                    message_interaction_write::Preparation::ReactionAlreadyExists => {
                        return Err(ApiError::ReactionAlreadyExists);
                    }
                    message_interaction_write::Preparation::ReactionDoesNotExist => {
                        return Err(ApiError::ReactionDoesNotExist);
                    }
                    message_interaction_write::Preparation::InvalidSubmessage(message) => {
                        return Err(ApiError::BadRequest(message));
                    }
                    message_interaction_write::Preparation::Delegate => {
                        unreachable!("delegation precedes recording activity");
                    }
                };
                let effects = prepared.apply().await?;
                let publisher = state.activity.as_ref().expect("message interaction activity configured");
                let queues = publisher.notification_queues(realm_id, &effects.recipients)
                    .await.ok_or(ApiError::NotificationUnavailable)?;
                let notifying_sender = if let Some(sender) = effects.notifying_sender {
                    Some((sender, publisher.notification_queue(realm_id, sender)
                        .await.ok_or(ApiError::NotificationUnavailable)?))
                } else {
                    None
                };
                let manifest = state.message_interaction_cache_manifest.as_ref().expect("message cache configured");
                let invalidate_error = |error| {
                    eprintln!("Could not invalidate cache for message {}: {error}", change.message);
                    ApiError::MessageCacheUnavailable
                };
                realm_cache::invalidate(manifest, Entries::MessageDictionary, change.message)
                    .await.map_err(invalidate_error)?;
                prepared.commit().await?;
                let invalidation = realm_cache::invalidate(manifest, Entries::MessageDictionary, change.message)
                    .await.map_err(invalidate_error);
                let notify_error = |error| {
                    eprintln!("Could not confirm message interaction event for realm {realm_id}: {error}");
                    ApiError::NotificationUnavailable
                };
                if let Some((sender, queue)) = notifying_sender {
                    let mut notice = effects.event.clone();
                    notice["notify"] = serde_json::json!(true);
                    publisher.notify_user(queue, sender, notice).await.map_err(notify_error)?;
                }
                if effects.recipients.is_empty() {
                    publisher.notify_event(realm_id, &[], effects.event).await.map_err(notify_error)?;
                } else {
                    publisher.notify_queues(queues, effects.event).await.map_err(notify_error)?;
                }
                if let Some((sender, reaction)) = effects.push {
                    let shards = state.message_read_mobile_shards.expect("mobile notifications configured");
                    let queue = message_read_write::mobile_queue_name(sender as u32 % shards, shards);
                    publisher.publish(&queue, serde_json::json!({
                        "type": "reaction", "user_profile_id": sender, "reaction_id": reaction,
                    })).await.map_err(notify_error)?;
                }
                invalidation?;
                let extra = ignored_parameters(&form, change.fields());
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{extra}}}\n"));
            }
            if let (WriteOperation::WriteDefaultChannels(change), Some(prepared)) = (write, prepared_defaults) {
                let (events, recipients) = prepared.apply().await?;
                if events.is_empty() {
                    prepared.commit().await?;
                } else {
                    let publisher = state.activity.as_ref().expect("default channel activity configured");
                    let queues = publisher.notification_queues(realm_id, &recipients)
                        .await.ok_or(ApiError::NotificationUnavailable)?;
                    prepared.commit().await?;
                    for event in events {
                        publisher.notify_queues(queues.clone(), event).await.map_err(|error| {
                            eprintln!("Could not confirm default channel notification for realm {realm_id}: {error}");
                            ApiError::NotificationUnavailable
                        })?;
                    }
                }
                let extra = ignored_parameters(&form, change.fields());
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{extra}}}\n"));
            }
            if let WriteOperation::WriteMutedUser(change) = write {
                state.update_muted_user(change, user_id, realm_id).await?;
                return Ok("{\"result\":\"success\",\"msg\":\"\"}\n".to_owned());
            }
            if let WriteOperation::ZCommand(command) = write {
                let changed = if let Some(change) = command.change() {
                    state.save_user_settings(change, user_id, realm_id).await?
                } else {
                    false
                };
                let msg = serde_json::to_string(command.message(changed)).expect("command response serializes");
                let fields = if form.has_query_client() { &["command", "client"][..] } else { &["command"][..] };
                let extra = ignored_parameters(&form, fields);
                return Ok(format!("{{\"result\":\"success\",\"msg\":{msg}{extra}}}\n"));
            }
            if let WriteOperation::UserSettings(change) = write {
                if let Some(language) = change.default_language()
                    && !state.default_language_choices.as_ref().is_some_and(|choices| choices.contains(language))
                {
                    return Err(ApiError::BadRequest("Invalid default_language"));
                }
                let mut processed = change.processed(&form);
                if change.is_general() && form.value("new_password").is_some() {
                    renewed_session_cookie = state.change_native_password(
                        &database, (user_id, realm_id), &form, browser_session, &mut rate_limit,
                    ).await?;
                    processed.extend(native_password_change::FIELDS);
                }
                state.save_user_settings(change, user_id, realm_id).await?;
                let extra = ignored_parameters(&form, &processed);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{extra}}}\n"));
            }
            if matches!(write, WriteOperation::MarkAllRead) {
                let complete = state.mark_all_read(user_id, realm_id).await?;
                let extra = ignored_parameters(&form, &["client"]);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\",\"complete\":{complete}{extra}}}\n"));
            }
            if let WriteOperation::MarkChannelRead(selection) = write {
                state.mark_channel_read(selection, user_id, realm_id).await?;
                let extra = ignored_parameters(&form, selection.fields());
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{extra}}}\n"));
            }
            if let (WriteOperation::WriteMessageNarrowFlags(change, _), Some(window)) = (write, flag_window) {
                let first = window.ids.first().copied();
                let last = window.ids.last().copied();
                let count = window.ids.len();
                let mut change = change.clone();
                change.requested = window.ids;
                let (changed, ignored) = state.update_message_flags(&change, user_id, realm_id).await?;
                let data = serde_json::json!({
                    "processed_count": count, "updated_count": changed,
                    "first_processed_id": first, "last_processed_id": last,
                    "found_oldest": window.found_oldest, "found_newest": window.found_newest,
                    "ignored_because_not_subscribed_channels": ignored,
                });
                let extra = ignored_parameters(&form, message_flag_write::NARROW_FIELDS);
                let data = serde_json::to_string(&data).expect("narrow flags serialize");
                let fields = &data[1..data.len() - 1];
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\",{fields}{extra}}}\n"));
            }
            if let WriteOperation::WriteMessageFlags(change) = write {
                let (_, ignored) = state.update_message_flags(change, user_id, realm_id).await?;
                let ignored = serde_json::to_string(&ignored).expect("channel IDs serialize");
                let ids = serde_json::to_string(&change.requested).expect("message IDs serialize");
                let extra = ignored_parameters(&form, message_flag_write::FIELDS);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\",\"messages\":{ids},\"ignored_because_not_subscribed_channels\":{ignored}{extra}}}\n"));
            }
            if let (WriteOperation::E2eeTestPush(_), Some(prepared)) = (write, prepared_e2ee_push) {
                let activity = state.activity.as_ref().expect("E2EE push tests require RabbitMQ");
                let bouncer = state.push_test_policy.as_ref().expect("push bouncer configured");
                let policy = state.push_e2ee_test_policy.as_ref().expect("E2EE push test configured");
                let effects = match push_e2ee_test::request(bouncer, prepared).await {
                    push_e2ee_test::ResultKind::Error(error) => return Err(ApiError::E2eePushTest(error)),
                    push_e2ee_test::ResultKind::RealmDisabled => None,
                    push_e2ee_test::ResultKind::Success(effects) => Some(effects),
                };
                let failure = match &effects {
                    None => Some(push_e2ee_test::Failure::AdminAction),
                    Some(effects) if effects.all_deleted => Some(push_e2ee_test::Failure::NoActive),
                    Some(_) => None,
                };
                let mut client = state.database.writer().await.map_err(ApiError::database_unavailable)?;
                let writes = push_e2ee_test::write(client.transaction().await?, &policy.cache, user_id, realm_id, effects).await?;
                let own = if writes.cleared.is_empty() { None } else {
                    Some(activity.notification_queues(realm_id, &[user_id]).await.ok_or(ApiError::NotificationUnavailable)?)
                };
                let realm = if let Some((cache, viewers)) = &writes.cache {
                    let queues = activity.notification_queues(realm_id, viewers).await.ok_or(ApiError::NotificationUnavailable)?;
                    policy.cache.invalidate(cache).await.map_err(ApiError::database_unavailable)?;
                    Some(queues)
                } else {
                    None
                };
                writes.transaction.commit().await?;
                if let Some((cache, _)) = writes.cache {
                    policy.cache.invalidate(&cache).await.map_err(ApiError::database_unavailable)?;
                }
                if let Some(queues) = own {
                    for id in writes.cleared {
                        let event = serde_json::json!({"type":"device","op":"update","device_id":id,"push_token_id":null});
                        activity.notify_queues(queues.clone(), event).await.map_err(|_| ApiError::NotificationUnavailable)?;
                    }
                }
                if let Some(queues) = realm {
                    for event in writes.realm_updates {
                        activity.notify_queues(queues.clone(), event).await.map_err(|_| ApiError::NotificationUnavailable)?;
                    }
                }
                if writes.recent {
                    policy.record_recent().await.map_err(ApiError::database_unavailable)?;
                }
                if let Some(error) = failure {
                    return Err(ApiError::E2eePushTest(error));
                }
                let extra = ignored_parameters(&form, push_e2ee_test::FIELDS);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{extra}}}\n"));
            }
            if let (WriteOperation::TestPush(_), Some(prepared)) = (write, prepared_push) {
                let policy = state.push_test_policy.as_ref().expect("push bouncer configured");
                policy.send(prepared).await.map_err(ApiError::PushTest)?;
                let extra = ignored_parameters(&form, push_test::FIELDS);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{extra}}}\n"));
            }
            if let WriteOperation::OnboardingWrite(input) = write {
                let activity = state.activity.as_ref().expect("onboarding requires RabbitMQ");
                let queues = activity.notification_queues(realm_id, &[user_id]).await.ok_or(ApiError::NotificationUnavailable)?;
                if let Some(reminder) = onboarding_reminder.take() {
                    reminder.job.save_message(&reminder.request, reminder.client, Some(reminder.delivery)).await?;
                }
                drop(onboarding_reminder);
                let mut writer = match onboarding_writer {
                    Some(writer) => writer,
                    None => state.database.writer().await.map_err(ApiError::database_unavailable)?,
                };
                let tx = writer.transaction().await?;
                let policy = state.onboarding_write_policy.as_ref().expect("onboarding configured");
                let event = policy.mark(&tx, user_id, &input.step).await?;
                tx.commit().await?;
                activity.notify_queues(queues, event).await.map_err(|_| ApiError::NotificationUnavailable)?;
                let extra = ignored_parameters(&form, onboarding_write::FIELDS);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{extra}}}\n"));
            }
            if let Some(prepared) = prepared_realm_deactivation {
                let activity = state.activity.as_ref().expect("realm deactivation activity configured");
                let manifest = state.user_deactivation_cache.as_deref().expect("deactivation cache configured");
                let signed = state.sessions.as_deref().expect("Django sessions configured");
                let queues = activity.notification_queues(realm_id, &prepared.recipients)
                    .await.ok_or(ApiError::NotificationUnavailable)?;
                manifest.invalidate(&prepared.cache).await.map_err(ApiError::database_unavailable)?;
                manifest.invalidate(&prepared.realm_cache).await.map_err(ApiError::database_unavailable)?;
                prepared.transaction.commit().await?;
                let profiles = manifest.invalidate(&prepared.cache).await;
                let realm_cache = manifest.invalidate(&prepared.realm_cache).await;
                let notice = activity.notify_queues(queues, serde_json::json!({"type":"realm","op":"deactivated","realm_id":realm_id})).await;
                let sessions = user_deactivate::delete_sessions(database.as_ref(), signed, manifest, &prepared.users, state.user_deactivation_session_cache_prefix.as_deref()).await;
                let mut email_failed = false;
                for email in prepared.emails {
                    if let Err(error) = activity.publish(invite_resend::QUEUE, email).await {
                        eprintln!("Could not confirm deactivation email for realm {realm_id}: {error}");
                        email_failed = true;
                    }
                }
                profiles.map_err(ApiError::database_unavailable)?;
                realm_cache.map_err(ApiError::database_unavailable)?;
                sessions.map_err(ApiError::database_unavailable)?;
                notice.map_err(|_| ApiError::NotificationUnavailable)?;
                if email_failed {
                    return Err(ApiError::NotificationUnavailable);
                }
                let extra = ignored_parameters(&form, realm_deactivate::FIELDS);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{extra}}}\n"));
            }
            if let Some(prepared) = prepared_invite_create {
                let activity = state.activity.as_ref().expect("initial invitations require RabbitMQ");
                let queues = activity.notification_queues(realm_id, &prepared.audience)
                    .await.ok_or(ApiError::NotificationUnavailable)?;
                prepared.transaction.commit().await?;
                prepared.email.publish(activity).await.map_err(|error| {
                    eprintln!("Could not confirm initial invitation email for realm {realm_id}: {error}");
                    ApiError::NotificationUnavailable
                })?;
                activity.notify_queues(queues, multiuse_invite_write::notification()).await.map_err(|error| {
                    eprintln!("Could not confirm initial invitation notification for realm {realm_id}: {error}");
                    ApiError::NotificationUnavailable
                })?;
                let extra = ignored_parameters(&form, invite_create::FIELDS);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{extra}}}\n"));
            }
            if let Some(prepared) = prepared_invite_resend {
                let activity = state.activity.as_ref().expect("invitation resends require RabbitMQ");
                if !activity.ready().await {
                    return Err(ApiError::NotificationUnavailable);
                }
                prepared.transaction.commit().await?;
                prepared.email.publish(activity).await.map_err(|error| {
                    eprintln!("Could not confirm invitation email for realm {realm_id}: {error}");
                    ApiError::NotificationUnavailable
                })?;
                let extra = ignored_parameters(&form, &["client"]);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{extra}}}\n"));
            }
            if let (WriteOperation::CreateMultiuseInvite(change), Some(invite)) = (write, prepared_multiuse_invite) {
                let (link, recipients) = invite.apply(change).await?.ok_or(ApiError::DatabaseUnavailable)?;
                let publisher = state.activity.as_ref().expect("multiuse invite activity configured");
                let queues = publisher.notification_queues(realm_id, &recipients)
                    .await.ok_or(ApiError::NotificationUnavailable)?;
                invite.commit().await?;
                publisher.notify_queues(queues, multiuse_invite_write::notification()).await.map_err(|error| {
                    eprintln!("Could not confirm invite creation notification for realm {realm_id}: {error}");
                    ApiError::NotificationUnavailable
                })?;
                let link = serde_json::to_string(&link).expect("invite link serializes");
                let extra = ignored_parameters(&form, multiuse_invite_write::FIELDS);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\",\"invite_link\":{link}{extra}}}\n"));
            }
            if let Some(removal) = prepared_invitation {
                let (event, recipients) = removal.apply().await?;
                let publisher = state.activity.as_ref().expect("invitation activity configured");
                let queues = publisher.notification_queues(realm_id, &recipients)
                    .await.ok_or(ApiError::NotificationUnavailable)?;
                removal.commit().await?;
                publisher.notify_queues(queues, event).await.map_err(|error| {
                    eprintln!("Could not confirm invite notification for realm {realm_id}: {error}");
                    ApiError::NotificationUnavailable
                })?;
                let processed: &[_] = if form.has_query_client() { &["client"] } else { &[] };
                let extra = ignored_parameters(&form, processed);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{extra}}}\n"));
            }
            if let WriteOperation::WriteSubscriptions { bulk, changes } = write {
                state.update_subscription_settings(changes, user_id, realm_id).await?;
                let processed: &[_] = if bulk {
                    &["client", "subscription_data"]
                } else if form.has_query_client() {
                    &["client", "property", "value"]
                } else {
                    &["property", "value"]
                };
                let extra = ignored_parameters(&form, processed);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{extra}}}\n"));
            }
            if let Some(prepared) = prepared_emoji_upload {
                let publisher = state.activity.as_ref().expect("emoji uploads require RabbitMQ");
                let config = state.realm_emoji_upload.as_ref().expect("emoji uploads configured");
                let queues = publisher.notification_queues(realm_id, &prepared.recipients)
                    .await.ok_or(ApiError::NotificationUnavailable)?;
                state.invalidate_realm_emoji_cache(realm_id).await?;
                realm_emoji_upload::save(Arc::clone(&config.storage), prepared.path, prepared.data, prepared.png)
                    .await.map_err(ApiError::database_unavailable)?;
                prepared.transaction.commit().await?;
                state.invalidate_realm_emoji_cache(realm_id).await?;
                publisher.notify_queues(queues, prepared.event).await.map_err(|error| {
                    eprintln!("Could not confirm custom emoji upload for realm {realm_id}: {error}");
                    ApiError::NotificationUnavailable
                })?;
                let extra = ignored_parameters(&form, &["client"]);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{extra}}}\n"));
            }
            if let Some(removal) = prepared_emoji {
                let base = state.emoji_url_base.as_deref().expect("emoji URL configured");
                let (event, recipients) = removal.apply(base).await?;
                let publisher = state.activity.as_ref().expect("emoji activity configured");
                let queues = publisher.notification_queues(realm_id, &recipients)
                    .await.ok_or(ApiError::NotificationUnavailable)?;
                state.invalidate_realm_emoji_cache(realm_id).await?;
                removal.commit().await?;
                // Clear entries a reader may have repopulated before commit.
                let cache = state.invalidate_realm_emoji_cache(realm_id).await;
                publisher.notify_queues(queues, event).await.map_err(|error| {
                    eprintln!("Could not confirm emoji notification for realm {realm_id}: {error}");
                    ApiError::NotificationUnavailable
                })?;
                cache?;
                return Ok("{\"result\":\"success\",\"msg\":\"\"}\n".to_owned());
            }
            if let WriteOperation::WriteTyping(typing) = write {
                if let Some((event, audience)) = typing_notice {
                    state.activity.as_ref().expect("typing activity configured")
                        .notify_event(realm_id, &audience, event).await.map_err(|error| {
                            eprintln!("Could not confirm typing notification for realm {realm_id}: {error}");
                            ApiError::NotificationUnavailable
                        })?;
                }
                let extra = ignored_parameters(&form, &typing.processed());
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{extra}}}\n"));
            }
            if let Some(prepared) = prepared_profile {
                let (recipients, events) = prepared.apply(user_id, realm_id).await?;
                if !events.is_empty() {
                    let publisher = state.activity.as_ref().expect("profile data activity configured");
                    let queues = publisher.notification_queues(realm_id, &recipients)
                        .await.ok_or(ApiError::NotificationUnavailable)?;
                    for event in events {
                        publisher.notify_queues(queues.clone(), event).await.map_err(|error| {
                            eprintln!("Could not confirm profile data notification for user {user_id}: {error}");
                            ApiError::NotificationUnavailable
                        })?;
                    }
                }
                let processed: &[_] = if form.has_query_client() { &["data", "client"] } else { &["data"] };
                let extra = ignored_parameters(&form, processed);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{extra}}}\n"));
            }
            if let WriteOperation::UpdatePresence(update) = write {
                let payload = state.record_presence(update, user_id, realm_id, &request_client).await?;
                let fields = payload.map_or_else(String::new, |payload| {
                    let rendered = serde_json::to_string(&payload).expect("presence response serializes");
                    format!(",{}", &rendered[1..rendered.len() - 1])
                });
                let extra = ignored_parameters(&form, presence_write::FIELDS);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{fields}{extra}}}\n"));
            }
            if let Some(mut preview) = message_preview {
                state.activity.as_ref().expect("preview activity configured")
                    .enqueue_thumbnails(&preview.thumbnails).await.map_err(thumbnail_error)?;
                if let Some((content, urls)) = preview.website_draft {
                    let database = state.database.writer().await.map_err(ApiError::database_unavailable)?;
                    if let Some(rendered) = native_website_drafts::request(&database, user_id, &content, &preview.html, &urls).await? {
                        preview.html = rendered;
                    }
                }
                let mut html = std::borrow::Cow::Borrowed(preview.html.as_bytes());
                if crate::markdown_reply_links::is_mobile_client(request_client.as_bytes()) {
                    html = crate::markdown_reply_links::render(preview.html.as_bytes());
                }
                let rendered = serde_json::to_string(&String::from_utf8_lossy(&html)).expect("HTML serializes");
                let extra = ignored_parameters(&form, message_render::FIELDS);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\",\"rendered\":{rendered}{extra}}}\n"));
            }
            if let WriteOperation::WriteStatus(input) = write {
                let client = client_id.expect("user status writer client");
                state.update_user_status(input, user_id, realm_id, client).await?;
                let extra = ignored_parameters(
                    &form, &["status_text", "emoji_name", "emoji_code", "reaction_type", "client"],
                );
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{extra}}}\n"));
            }
            if write.is_realm_setting() {
                let prepared = prepared_realm.expect("realm change prepared before accounting");
                let RealmWriteReply { data, processed, event, recipients } = apply_realm_setting(write, &prepared, &form).await?;
                if let Some(event) = event {
                    let publisher = state.activity.as_ref().expect("realm settings writes require notifications");
                    let queues = publisher.notification_queues(realm_id, &recipients).await
                        .ok_or(ApiError::NotificationUnavailable)?;
                    if matches!(write, WriteOperation::RealmLinkifier(_)) {
                        let manifest = state.linkifier_cache_manifest.as_ref().expect("linkifier cache manifest configured");
                        realm_cache::invalidate(manifest, Entries::Linkifiers, realm_id).await.map_err(|error| {
                            eprintln!("Could not invalidate linkifier cache for realm {realm_id}: {error}");
                            ApiError::LinkifierCacheUnavailable
                        })?;
                    }
                    prepared.transaction.commit().await?;
                    publisher.notify_queues(queues, event).await.map_err(|error| {
                        eprintln!("Could not confirm settings notification for realm {realm_id}: {error}");
                        ApiError::NotificationUnavailable
                    })?;
                } else {
                    prepared.transaction.commit().await?;
                }
                let extra = processed.map_or_else(String::new, |processed| ignored_parameters(&form, &processed));
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{data}{extra}}}\n"));
            }
            if let WriteOperation::InvalidSchedule { error, .. } = write {
                return Err(ApiError::ScheduledParameter(error));
            }
            if matches!(write, WriteOperation::SetDmPin) {
                let pin = Pin::from_form(&form).map_err(ApiError::Form)?;
                state.update_dm_pin(pin, user_id, realm_id).await?;
                let extra = ignored_parameters(&form, &["user_ids", "pinned", "client"]);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{extra}}}\n"));
            }
            if matches!(write, WriteOperation::UpdateUserTopic) {
                let input = TopicUpdate::from_form(&form).map_err(|error| match error {
                    user_topics::InputError::Form(error) => ApiError::Form(error),
                    user_topics::InputError::Policy => ApiError::InvalidTopicVisibilityPolicy,
                })?;
                state.save_user_topic(input, user_id, realm_id).await?;
                let extra = ignored_parameters(&form, &["stream_id", "topic", "visibility_policy", "client"]);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{extra}}}\n"));
            }
            if matches!(write, WriteOperation::UpdateMutedTopic) {
                let input = TopicUpdate::from_legacy(&form).expect("legacy form checked before authentication");
                state.save_user_topic(input, user_id, realm_id).await?;
                let processed: &[_] = if form.has_query_client() {
                    &["op", "topic", "stream", "stream_id", "client"]
                } else {
                    &["op", "topic", "stream", "stream_id"]
                };
                let extra = ignored_parameters(&form, processed);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{extra}}}\n"));
            }
            if matches!(write, WriteOperation::DeleteBotStorage | WriteOperation::UpdateBotStorage) {
                let parameter = if matches!(write, WriteOperation::UpdateBotStorage) {
                    let storage = bot_storage::storage(&form).map_err(ApiError::Form)?;
                    let limit = state.bot_storage_size_limit.expect("bot storage update route configured");
                    let mut writer = state.database.writer().await.map_err(ApiError::database_unavailable)?;
                    if let Some(excess) = bot_storage::update(&mut writer, user_id, storage, limit).await? {
                        return Err(ApiError::BotStorageLimitExceeded { excess, limit });
                    }
                    bot_storage::STORAGE
                } else {
                    let keys = bot_storage::keys(&form).map_err(ApiError::Form)?;
                    let mut writer = state.database.writer().await.map_err(ApiError::database_unavailable)?;
                    if !bot_storage::delete(&mut writer, user_id, keys).await? {
                        return Err(ApiError::BotStorageKeyNotFound);
                    }
                    bot_storage::KEYS
                };
                let processed: &[_] = if form.has_query_client() {
                    &[parameter, "client"]
                } else {
                    &[parameter]
                };
                let extra = ignored_parameters(&form, processed);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{extra}}}\n"));
            }
            if let WriteOperation::EditNavigationView(fragment)
            | WriteOperation::DeleteNavigationView(fragment) = write
            {
                let update = if matches!(write, WriteOperation::EditNavigationView(_)) {
                    let update = NavigationViewUpdate::from_form(&form).map_err(ApiError::Form)?;
                    update.validate_name(fragment).map_err(ApiError::InvalidNavigationView)?;
                    Some(update)
                } else {
                    None
                };
                let activity = state
                    .activity
                    .as_ref()
                    .expect("navigation view writes require RabbitMQ");
                let queue = activity
                    .notification_queue(realm_id, user_id)
                    .await
                    .ok_or(ApiError::NotificationUnavailable)?;
                let (event, extra) = {
                    let mut writer = state
                        .database
                        .writer()
                        .await
                        .map_err(ApiError::database_unavailable)?;
                    if let Some(update) = update {
                        match update.apply(&mut writer, user_id, realm_id, fragment).await? {
                            UpdateOutcome::Updated => {}
                            UpdateOutcome::DuplicateName => {
                                return Err(ApiError::InvalidNavigationView(DUPLICATE_NAVIGATION_VIEW));
                            }
                            UpdateOutcome::Missing => return Err(ApiError::NavigationViewNotFound),
                        }
                        let processed: &[_] = if form.has_query_client() {
                            &["is_pinned", "name", "client"]
                        } else {
                            &["is_pinned", "name"]
                        };
                        (update.event(fragment), ignored_parameters(&form, processed))
                    } else {
                        if !navigation_views::delete(&mut writer, user_id, realm_id, fragment).await? {
                            return Err(ApiError::NavigationViewNotFound);
                        }
                        (serde_json::json!({"type": "navigation_view", "op": "remove", "fragment": fragment}), String::new())
                    }
                };
                activity.notify_user(queue, user_id, event).await.map_err(|error| {
                    eprintln!("Could not confirm navigation view notification for user {user_id}: {error}");
                    ApiError::NotificationUnavailable
                })?;
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{extra}}}\n"));
            }
            if matches!(write, WriteOperation::CreateNavigationView) {
                let view = navigation_views::NavigationView::from_form(&form).map_err(ApiError::Form)?;
                view.validate_name().map_err(ApiError::InvalidNavigationView)?;
                let activity = state
                    .activity
                    .as_ref()
                    .expect("navigation view creation requires RabbitMQ");
                let queue = activity
                    .notification_queue(realm_id, user_id)
                    .await
                    .ok_or(ApiError::NotificationUnavailable)?;
                let created = {
                    let mut writer = state
                        .database
                        .writer()
                        .await
                        .map_err(ApiError::database_unavailable)?;
                    view.create(&mut writer, user_id, realm_id).await?
                };
                if !created {
                    return Err(ApiError::InvalidNavigationView(DUPLICATE_NAVIGATION_VIEW));
                }
                activity.notify_user(queue, user_id, view.add_event()).await.map_err(|error| {
                    eprintln!("Could not confirm navigation view notification for user {user_id}: {error}");
                    ApiError::NotificationUnavailable
                })?;
                let extra = ignored_parameters(&form, &["fragment", "is_pinned", "name", "client"]);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{extra}}}\n"));
            }
            if matches!(write, WriteOperation::CreateDrafts) {
                require_draft_synchronization(&database, user_id).await?;
                let input = form.value("drafts").ok_or(ApiError::Form(FormError::Missing("drafts")))?;
                let input = draft_input::parse_http_draft_batch(input)
                    .map_err(|error| draft_schema_error("drafts", error))?;
                let config = state.draft_writes.as_ref().expect("draft POST configured");
                let activity = state.activity.as_ref().expect("draft creation requires RabbitMQ");
                let queue = activity.notification_queue(realm_id, user_id).await
                    .ok_or(ApiError::NotificationUnavailable)?;
                let (ids, fields) = {
                    let mut writer = state.database.writer().await.map_err(ApiError::database_unavailable)?;
                    draft_writes::create(&mut writer, user_id, realm_id, input, config.max_message_length,
                        &config.cross_realm_bot_emails).await?
                };
                activity.notify_user(
                    queue, user_id, serde_json::json!({"type": "drafts", "op": "add", "drafts": fields}),
                ).await.map_err(|error| {
                    eprintln!("Could not confirm draft creation notification for user {user_id}: {error}");
                    ApiError::NotificationUnavailable
                })?;
                let processed: &[_] = if form.has_query_client() { &["drafts", "client"] } else { &["drafts"] };
                let extra = ignored_parameters(&form, processed);
                let ids = serde_json::to_string(&ids).expect("IDs can serialize to JSON");
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\",\"ids\":{ids}{extra}}}\n"));
            }
            if let WriteOperation::EditDraft(id) = write {
                require_draft_synchronization(&database, user_id).await?;
                let input = form.value("draft").ok_or(ApiError::Form(FormError::Missing("draft")))?;
                let input = draft_input::parse_http_draft(input)
                    .map_err(|error| draft_schema_error("draft", error))?;
                let id = id.ok_or(ApiError::DraftNotFound)?;
                if !drafts::exists(&database, user_id, id).await? {
                    return Err(ApiError::DraftNotFound);
                }
                let config = state.draft_writes.as_ref().expect("draft PATCH configured");
                let activity = state.activity.as_ref().expect("draft editing requires RabbitMQ");
                let queue = activity.notification_queue(realm_id, user_id).await
                    .ok_or(ApiError::NotificationUnavailable)?;
                let event = {
                    let mut writer = state.database.writer().await.map_err(ApiError::database_unavailable)?;
                    draft_writes::edit(&mut writer, user_id, realm_id, id, input, config.max_message_length,
                        &config.cross_realm_bot_emails).await?
                };
                activity.notify_user(queue, user_id, event).await.map_err(|error| {
                    eprintln!("Could not confirm draft update notification for user {user_id}: {error}");
                    ApiError::NotificationUnavailable
                })?;
                let processed: &[_] = if form.has_query_client() { &["draft", "client"] } else { &["draft"] };
                let extra = ignored_parameters(&form, processed);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{extra}}}\n"));
            }
            if let WriteOperation::DeleteDraft(id) = write {
                require_draft_synchronization(&database, user_id).await?;
                let id = id.ok_or(ApiError::DraftNotFound)?;
                let activity = state
                    .activity
                    .as_ref()
                    .expect("draft deletion requires RabbitMQ");
                let queue = activity
                    .notification_queue(realm_id, user_id)
                    .await
                    .ok_or(ApiError::NotificationUnavailable)?;
                if !drafts::delete(&database, user_id, id).await? {
                    return Err(ApiError::DraftNotFound);
                }
                activity
                    .notify_user(
                        queue,
                        user_id,
                        serde_json::json!({
                            "type": "drafts", "op": "remove", "draft_id": id,
                        }),
                    )
                    .await
                    .map_err(|error| {
                        eprintln!("Could not confirm notification for draft {id}: {error}");
                        ApiError::NotificationUnavailable
                    })?;
                return Ok("{\"result\":\"success\",\"msg\":\"\"}\n".to_owned());
            }
            if matches!(write, WriteOperation::ScheduleMessage(_) | WriteOperation::ScheduleReminder(_)) {
                let (timestamp, create) = match write {
                    WriteOperation::ScheduleMessage(input) => (input.timestamp, input.id.is_none()),
                    WriteOperation::ScheduleReminder(input) => (Some(input.timestamp), true),
                    _ => unreachable!(),
                };
                // Django checks the edit header before the delivery time,
                // but validates recipient shape only after locking the job.
                let delivery = match prepared {
                    Preparation::BadHeader(_) => None,
                    _ => timestamp.map(delivery_time).transpose()?,
                };
                let activity = state.activity.as_ref().expect("scheduled writes require RabbitMQ");
                let mut prepared = require_scheduled_write(prepared, create, activity).await?;
                let alert = prepared.start_alert(&state.database, activity, create).await
                    .map_err(|_| ApiError::NotificationUnavailable)?;
                let mut prepared = match prepared.resolve(create).await? {
                    Resolution::Ready(write) => write,
                    Resolution::Denied(reason) => return Err(ApiError::ScheduledBadRequest(reason)),
                    Resolution::GroupMentionDenied(name, jobs) => {
                        activity.enqueue_thumbnails(&jobs).await.map_err(thumbnail_error)?;
                        return Err(ApiError::ScheduledGroupMentionDenied(name));
                    }
                    Resolution::MissingRecipient => return Err(ApiError::DatabaseUnavailable),
                };
                let queue = activity.notification_queue(realm_id, user_id).await
                    .ok_or(ApiError::NotificationUnavailable)?;
                // Creation renders before entering the save transaction.
                // Edits render inside it and enqueue thumbnails on commit.
                let thumbnails = std::mem::take(&mut prepared.thumbnails);
                if create {
                    activity.enqueue_thumbnails(&thumbnails).await.map_err(thumbnail_error)?;
                }
                let client = client_id.expect("scheduled write client");
                let (id, job) = match write {
                    WriteOperation::ScheduleMessage(input) => prepared.save_message(input, client, delivery).await?,
                    WriteOperation::ScheduleReminder(input) => prepared.save_reminder(
                        input, client, delivery.expect("reminder requires a delivery timestamp"),
                    ).await?,
                    _ => unreachable!(),
                };
                drop(scheduled_writer);
                if let Some(alert) = alert {
                    alert.publish().await.map_err(|_| ApiError::NotificationUnavailable)?;
                }
                if !create {
                    activity.enqueue_thumbnails(&thumbnails).await.map_err(thumbnail_error)?;
                }
                let (event, fields, processed) = if matches!(write, WriteOperation::ScheduleReminder(_)) {
                    (serde_json::json!({
                        "type": "reminders", "op": "add", "reminders": [job],
                    }), format!(",\"reminder_id\":{id}"), vec![
                        reminder_write::MESSAGE_ID, scheduled_messages::DELIVERY_TIMESTAMP,
                        reminder_write::NOTE, "client",
                    ])
                } else if !create {
                    (serde_json::json!({
                        "type": "scheduled_messages", "op": "update", "scheduled_message": job,
                    }), String::new(), scheduled_messages::processed_parameters(&form, false))
                } else {
                    (serde_json::json!({
                        "type": "scheduled_messages", "op": "add", "scheduled_messages": [job],
                    }), format!(",\"scheduled_message_id\":{id}"), scheduled_messages::processed_parameters(&form, true))
                };
                activity.notify_user(queue, user_id, event).await.map_err(|error| {
                    eprintln!("Could not confirm notification for scheduled message {id}: {error}");
                    ApiError::NotificationUnavailable
                })?;
                let extra = ignored_parameters(&form, &processed);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{fields}{extra}}}\n"));
            }
            if let WriteOperation::RescheduleMessage { id, timestamp } = write {
                let deliver_at = delivery_time(timestamp)?;
                let activity = state
                    .activity
                    .as_ref()
                    .expect("rescheduling requires RabbitMQ");
                let queue = activity
                    .notification_queue(realm_id, user_id)
                    .await
                    .ok_or(ApiError::NotificationUnavailable)?;
                let job = {
                    let mut writer = state
                        .database
                        .writer()
                        .await
                        .map_err(ApiError::database_unavailable)?;
                    let client_id = client_id.expect("activity recorded for reschedule");
                    match scheduled_messages::reschedule(
                        &mut writer, user_id, id, deliver_at, client_id,
                    )
                    .await?
                    {
                        RescheduleOutcome::Updated(job) => job,
                        RescheduleOutcome::Missing => {
                            return Err(ApiError::ScheduledJobNotFound(JobKind::Message));
                        }
                        RescheduleOutcome::Delivered => {
                            return Err(ApiError::ScheduledMessageAlreadySent);
                        }
                        RescheduleOutcome::NotUpdated => {
                            return Err(ApiError::database_unavailable(
                                "Scheduled message update did not affect any rows",
                            ));
                        }
                    }
                };
                activity
                    .notify_user(
                        queue,
                        user_id,
                        serde_json::json!({
                            "type": "scheduled_messages",
                            "op": "update",
                            "scheduled_message": job,
                        }),
                    )
                    .await
                    .map_err(|error| {
                        eprintln!("Could not confirm notification for scheduled message {id}: {error}");
                        ApiError::NotificationUnavailable
                    })?;
                let processed = scheduled_messages::processed_parameters(&form, false);
                let extra = ignored_parameters(&form, &processed);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{extra}}}\n"));
            }
            if let WriteOperation::DeleteScheduledJob(kind, id) = write {
                let id = id.ok_or(ApiError::ScheduledJobNotFound(kind))?;
                let activity = state
                    .activity
                    .as_ref()
                    .expect("scheduled job deletion requires RabbitMQ");
                let queue = activity
                    .notification_queue(realm_id, user_id)
                    .await
                    .ok_or(ApiError::NotificationUnavailable)?;
                let deleted = {
                    let mut writer = state
                        .database
                        .writer()
                        .await
                        .map_err(ApiError::database_unavailable)?;
                    scheduled_messages::delete(&mut writer, user_id, id, kind).await?
                };
                if !deleted {
                    return Err(ApiError::ScheduledJobNotFound(kind));
                }
                activity
                    .notify_user(queue, user_id, kind.removed_event(id))
                    .await
                    .map_err(|error| {
                        eprintln!("Could not confirm notification for scheduled job {id}: {error}");
                        ApiError::NotificationUnavailable
                    })?;
                let processed: &[_] = if form.has_query_client() { &["client"] } else { &[] };
                let extra = ignored_parameters(&form, processed);
                return Ok(format!("{{\"result\":\"success\",\"msg\":\"\"{extra}}}\n"));
            }
            if matches!(
                write,
                WriteOperation::AddAlertWords | WriteOperation::RemoveAlertWords
            ) {
                let adding = matches!(write, WriteOperation::AddAlertWords);
                state
                    .change_alert_words(&form, user_id, realm_id, adding)
                    .await?;
                // Django reads the current list again after the event has been published.
                let fields = Endpoint::AlertWords
                    .read(&database, user_id, realm_id, uri.query(), None, &state)
                    .await?;
                let processed: &[_] = if requested_write.is_some_and(WriteOperation::is_post)
                    || form.has_query_client()
                {
                    &["alert_words", "client"]
                } else {
                    &["alert_words"]
                };
                let extra = ignored_parameters(&form, processed);
                return Ok(format!(
                    "{{\"result\":\"success\",\"msg\":\"\",{fields}{extra}}}\n"
                ));
            }

            let max = state
                .saved_snippet_max_content_length
                .expect("write route configured");
            let activity = state
                .activity
                .as_ref()
                .expect("saved snippet writes require RabbitMQ");
            let queue = activity.notification_queue(realm_id, user_id).await;
            let mut result_fields = String::new();
            let change = match write {
                WriteOperation::CreateSnippet => {
                    let (title, content) = form.create_values(max).map_err(ApiError::Form)?;
                    if queue.is_none() {
                        return Err(ApiError::NotificationUnavailable);
                    }
                    let snippet =
                        saved_snippets::create(&database, user_id, realm_id, title, content)
                            .await?;
                    result_fields = format!(",\"saved_snippet_id\":{}", snippet.id);
                    Some(SnippetEvent::Added(snippet))
                }
                WriteOperation::EditSnippet(id) => {
                    let (title, content) = form.edit_values(max).map_err(ApiError::Form)?;
                    if title.is_none() && content.is_none() {
                        None
                    } else {
                        let id = id.ok_or(ApiError::SnippetNotFound)?;
                        if queue.is_none() {
                            return Err(ApiError::NotificationUnavailable);
                        }
                        let snippet = saved_snippets::edit(&database, user_id, id, title, content)
                            .await?
                            .ok_or(ApiError::SnippetNotFound)?;
                        Some(SnippetEvent::Updated(snippet))
                    }
                }
                WriteOperation::DeleteSnippet(id) => {
                    let id = id.ok_or(ApiError::SnippetNotFound)?;
                    if queue.is_none() {
                        return Err(ApiError::NotificationUnavailable);
                    }
                    if !saved_snippets::delete(&database, user_id, id).await? {
                        return Err(ApiError::SnippetNotFound);
                    }
                    Some(SnippetEvent::Removed(id))
                }
                WriteOperation::AddAlertWords
                | WriteOperation::RemoveAlertWords
                | WriteOperation::CreateNavigationView
                | WriteOperation::EditNavigationView(_)
                | WriteOperation::DeleteNavigationView(_)
                | WriteOperation::CreateDrafts
                | WriteOperation::EditDraft(_)
                | WriteOperation::SetDmPin
                | WriteOperation::UpdateUserTopic
                | WriteOperation::UpdateMutedTopic
                | WriteOperation::WriteMutedUser(_)
                | WriteOperation::WriteDefaultChannels(_)
                | WriteOperation::WriteMessageInteraction(_)
                | WriteOperation::RealmDomain(_)
                | WriteOperation::RealmPlayground(_)
                | WriteOperation::RealmLinkifier(_)
                | WriteOperation::RealmUserDefaults(_)
                | WriteOperation::WriteDevice(_)
                | WriteOperation::WriteMessageContent(_)
                | WriteOperation::WriteMessageDelete(_)
                | WriteOperation::WriteTopicDelete(_)
                | WriteOperation::WriteOwnSubscription(_)
                | WriteOperation::WritePushToken(_)
                | WriteOperation::WritePushRegistration(_)
                | WriteOperation::DeactivateUser(_)
                | WriteOperation::ReactivateUser(_)
                | WriteOperation::ResendInvite(_)
                | WriteOperation::CreateEmailInvite(_)
                | WriteOperation::CreateMultiuseInvite(_)
                | WriteOperation::WriteGroupMetadata(_)
                | WriteOperation::WriteApiKey(_)
                | WriteOperation::WriteGroupSubgroups(_)
                | WriteOperation::WriteGroupDeactivate(_)
                | WriteOperation::WriteGroupCreate(_)
                | WriteOperation::WriteChannelCreate(_)
                | WriteOperation::WriteChannelMutation(_)
                | WriteOperation::WriteRealmExport(_)
                | WriteOperation::DeleteRealmExport(_)
                | WriteOperation::DeleteAttachment(_)
                | WriteOperation::UploadAttachment(_)
                | WriteOperation::WriteBotSettings(_)
                | WriteOperation::WriteRealmSettings(_)
                | WriteOperation::WriteRealmAsset(_)
                | WriteOperation::WriteUserName(_)
                | WriteOperation::UploadAvatar(_)
                | WriteOperation::ResetAvatar
                | WriteOperation::WriteGroupMembership(_)
                | WriteOperation::ChannelFolder(_)
                | WriteOperation::ProfileField(_)
                | WriteOperation::ProfileData(_)
                | WriteOperation::WriteTyping(_)
                | WriteOperation::UploadEmoji(_)
                | WriteOperation::DeactivateEmoji(_)
                | WriteOperation::RevokeInvitation(..)
                | WriteOperation::WriteSubscriptions { .. }
                | WriteOperation::WriteStatus(_)
                | WriteOperation::RenderMessage(_)
                | WriteOperation::SendMessage(_)
                | WriteOperation::SendWelcomeMessage(_)
                | WriteOperation::MessageReport(_)
                | WriteOperation::UserCreate(_)
                | WriteOperation::BotCreate(_)
                | WriteOperation::SessionApiKey(_)
                | WriteOperation::CreateVideoCall(..)
                | WriteOperation::OAuthVideoCall(_)
                | WriteOperation::RegisterEvents(_)
                | WriteOperation::DeactivateRealm(_)
                | WriteOperation::OnboardingWrite(_)
                | WriteOperation::TestPush(_)
                | WriteOperation::E2eeTestPush(_)
                | WriteOperation::WriteMessageFlags(_)
                | WriteOperation::WriteMessageNarrowFlags(..)
                | WriteOperation::MarkChannelRead(_)
                | WriteOperation::MarkAllRead
                | WriteOperation::UserSettings(_)
                | WriteOperation::ZCommand(_)
                | WriteOperation::UpdatePresence(_)
                | WriteOperation::DeleteDraft(_)
                | WriteOperation::DeleteScheduledJob(..)
                | WriteOperation::ScheduleMessage(_)
                | WriteOperation::ScheduleReminder(_)
                | WriteOperation::InvalidSchedule { .. }
                | WriteOperation::RescheduleMessage { .. }
                | WriteOperation::DeleteBotStorage
                | WriteOperation::UpdateBotStorage => {
                    unreachable!("handled above")
                }
            };
            if let Some(event) = change {
                activity
                    .notify_user(
                        queue.expect("mutation requires a notification queue"),
                        user_id,
                        event.payload(),
                    )
                    .await
                    .map_err(|error| {
                        eprintln!(
                            "Could not confirm notification for saved snippet {}: {error}",
                            event.snippet_id()
                        );
                        ApiError::NotificationUnavailable
                    })?;
            }
            if matches!(write, WriteOperation::DeleteSnippet(_)) {
                // Django's delete view returns a plain success response.
                return Ok("{\"result\":\"success\",\"msg\":\"\"}\n".to_owned());
            }
            // Django identifies the client before it parses the PATCH body.
            let processed: &[_] =
                if !matches!(write, WriteOperation::EditSnippet(_)) || form.has_query_client() {
                    &["title", "content", "client"]
                } else {
                    &["title", "content"]
                };
            let extra = ignored_parameters(&form, processed);
            return Ok(format!(
                "{{\"result\":\"success\",\"msg\":\"\"{result_fields}{extra}}}\n"
            ));
        }
        if let Endpoint::ChannelIcon(channel) = endpoint {
            asset_reply = Some(channel_icon_reply(&state, &database, Some(user_id), realm_id, channel, uri.query()).await?);
            return Ok(String::new());
        }
        if matches!(endpoint, Endpoint::RealmIcon | Endpoint::RealmLogo) {
            let asset = if matches!(endpoint, Endpoint::RealmLogo) {
                let form = Form::from_query(uri.query()).map_err(ApiError::Form)?;
                let night = form.json_bool("night").map_err(ApiError::Form)?
                    .ok_or(ApiError::Form(FormError::Missing("night")))?;
                Asset::Logo { night }
            } else {
                Asset::Icon
            };
            let policy = state.realm_asset_policy.as_deref().expect("realm asset policy configured");
            let location = realm_assets::redirect_url(&database, realm_id, asset, policy, uri.query())
                .await?.ok_or(ApiError::DeactivatedRealm)?;
            let location = HeaderValue::try_from(location).expect("realm asset locations are URI encoded");
            asset_reply = Some(AssetReply::Redirect(location));
            return Ok(String::new());
        }
        let fields = if matches!(endpoint, Endpoint::SinglePresence) {
            presence_fields(&state, &database, user_id, realm_id, target.expect("decoded presence target")).await?
        } else {
            endpoint.read(&database, user_id, realm_id, uri.query(), target, &state).await?
        };
        if billing_redirect {
            return Ok(String::new());
        }
        Ok(format!(
            "{{\"result\":\"success\",\"msg\":\"\",{fields}}}\n"
        ))
    }
    .await;
    if delegate {
        return match endpoint {
            Endpoint::Reminders => reminder_write::django_fallback(browser),
            Endpoint::RealmExports | Endpoint::RealmExportWrite => {
                realm_exports::django_fallback(browser)
            }
            Endpoint::RealmDomains => realm_domain_write::django_fallback(browser),
            Endpoint::RealmUserDefaults => realm_user_defaults_write::django_fallback(browser),
            Endpoint::DeviceWrite => device_write::django_fallback(browser),
            Endpoint::PushTokenWrite => push_token_write::django_fallback(browser),
            Endpoint::PushRegistrationWrite => push_registration_write::django_fallback(browser),
            Endpoint::GroupMetadataWrite => group_metadata_write::django_fallback(browser),
            Endpoint::ApiKeyWrite(_) => api_key_write::django_fallback(browser),
            Endpoint::GroupSubgroupsWrite => group_subgroups_write::django_fallback(browser),
            Endpoint::GroupDeactivateWrite => group_deactivate_write::django_fallback(browser),
            Endpoint::GroupCreateWrite => group_create_write::django_fallback(browser),
            Endpoint::ChannelCreateWrite => channel_create_write::django_fallback(browser),
            Endpoint::ChannelIconUpload => channel_mutation_write::upload_fallback(browser),
            Endpoint::ChannelMutationWrite(icon) => {
                channel_mutation_write::django_fallback(browser, icon)
            }
            Endpoint::GroupMembershipWrite => group_membership_write::django_fallback(browser),
            Endpoint::RealmPlaygrounds => realm_playgrounds::django_fallback(browser),
            Endpoint::ChannelFolders => channel_folder_write::django_fallback(browser),
            Endpoint::BigBlueButtonLink => bigbluebutton_link::django_fallback(browser),
            Endpoint::VideoCallCreate(_) => video_call_create::django_fallback(browser),
            Endpoint::OAuthVideoCall(_) => oauth_video_call::django_fallback(browser),
            Endpoint::EventRegister => event_register::django_fallback(browser),
            Endpoint::RealmDeactivate => realm_deactivate::django_fallback(browser),
            Endpoint::OnboardingWrite => onboarding_write::django_fallback(browser),
            Endpoint::PushTest => push_test::django_fallback(browser),
            Endpoint::E2eePushTest => push_e2ee_test::django_fallback(browser),
            Endpoint::ChannelEmail(_) => channel_email::django_fallback(browser),
            Endpoint::ChannelTopics(_) => channel_topics::web_fallback(),
            Endpoint::RealmExportDelete => realm_export_delete::django_fallback(browser),
            Endpoint::AttachmentDelete => attachment_delete::django_fallback(browser),
            Endpoint::AttachmentUpload => attachment_upload::django_fallback(browser),
            Endpoint::BotSettingsWrite => bot_settings_write::django_fallback(browser),
            Endpoint::RealmSettingsWrite => realm_settings_write::django_fallback(browser),
            Endpoint::RealmAssetUpload => realm_asset_upload::django_fallback(browser),
            Endpoint::RealmAssetWrite => realm_asset_write::django_fallback(browser),
            Endpoint::UserNameWrite => user_name_write::django_fallback(browser),
            Endpoint::AvatarUpload => avatar_upload::django_fallback(browser),
            Endpoint::AvatarReset => avatar_reset::django_fallback(browser),
            Endpoint::ThumbnailStatus => thumbnail_read::django_fallback(browser),
            Endpoint::AttachmentUrl => {
                attachment_url::django_fallback(uri.path().starts_with("/json/"))
            }
            Endpoint::CustomProfileFields => profile_field_write::django_fallback(browser),
            Endpoint::ProfileData => profile_data_write::django_fallback(browser),
            Endpoint::Typing => typing_write::django_fallback(browser),
            Endpoint::RealmEmojiUpload => realm_emoji_upload::django_fallback(browser),
            Endpoint::RealmEmoji => realm_emoji_write::django_fallback(browser),
            Endpoint::MutedUsers => muted_user_write::django_fallback(browser),
            Endpoint::DefaultChannels => default_channels_write::django_fallback(browser),
            Endpoint::MessageInteraction => message_interaction_write::django_fallback(browser),
            Endpoint::InvitationList => invitation_write::django_fallback(browser),
            Endpoint::UserDeactivation(target) => user_deactivate::django_fallback(browser, target),
            Endpoint::UserReactivation => user_reactivate::django_fallback(browser),
            Endpoint::InviteResend => invite_resend::django_fallback(browser),
            Endpoint::InviteCreate => invite_create::django_fallback(browser),
            Endpoint::MultiuseInviteWrite => multiuse_invite_write::django_fallback(browser),
            Endpoint::UserSettings => user_settings_write::django_fallback(browser),
            Endpoint::ZCommand => user_settings_write::command_fallback(browser),
            Endpoint::MessageRender => message_render::django_fallback(browser),
            Endpoint::MessageHistory(..) => message_history::django_fallback(browser),
            Endpoint::ReadMessage(_)
            | Endpoint::MessageContentWrite
            | Endpoint::MessageDeleteWrite => read_message::django_fallback(browser),
            Endpoint::NarrowMatches => narrow_matches::django_fallback(browser),
            Endpoint::WelcomeMessage => welcome_message::django_fallback(browser),
            Endpoint::MessageReport => message_report::django_fallback(browser),
            Endpoint::UserCreate => user_create::django_fallback(browser),
            Endpoint::SessionApiKey => password_api_key::session_fallback(),
            Endpoint::FetchMessages | Endpoint::SendMessage => {
                message_fetch_read::django_fallback(browser)
            }
            Endpoint::MessageSummary => message_summary::django_fallback(browser),
            Endpoint::SelfHostedBilling { redirect } => {
                self_hosted_billing::django_fallback(redirect)
            }
            Endpoint::MessageFlagsNarrow => message_flag_write::django_fallback(browser),
            Endpoint::Bots | Endpoint::BotKey(_) | Endpoint::BotCreate => {
                bot_reads::django_fallback(browser)
            }
            Endpoint::TopicDeleteWrite => topic_delete_write::django_fallback(browser),
            Endpoint::OwnSubscriptionWrite(_) => own_subscription_write::django_fallback(browser),
            Endpoint::Linkifiers => realm_linkifier_write::django_fallback(browser),
            _ => scheduled_messages::django_fallback(browser),
        };
    }
    let mut response = match (data, asset_reply) {
        (Ok(_), Some(AssetReply::Image(bytes))) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "image/png"),
                (header::CACHE_CONTROL, NEVER_CACHE),
                (header::VARY, "Accept-Language"),
            ],
            bytes,
        )
            .into_response(),
        (Ok(_), Some(AssetReply::NotFound)) => (
            StatusCode::NOT_FOUND,
            [
                (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                (header::CACHE_CONTROL, NEVER_CACHE),
                (header::VARY, "Accept-Language"),
            ],
            "",
        )
            .into_response(),
        (Ok(_), Some(AssetReply::Redirect(location))) => (
            StatusCode::FOUND,
            [
                (header::LOCATION, location),
                (
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("text/html; charset=utf-8"),
                ),
                (header::CACHE_CONTROL, HeaderValue::from_static(NEVER_CACHE)),
                (header::VARY, HeaderValue::from_static("Accept-Language")),
            ],
            "",
        )
            .into_response(),
        (Ok(_), None) if billing_redirect => (
            StatusCode::FOUND,
            [
                (header::LOCATION, self_hosted_billing::NOT_CONFIGURED_URL),
                (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            ],
        )
            .into_response(),
        (Ok(body), None) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "application/json"),
                (header::CACHE_CONTROL, NEVER_CACHE),
                (header::VARY, "Accept-Language"),
            ],
            body,
        )
            .into_response(),
        (Err(error), _) => {
            // Django evaluates typed-parameter templates at import under its
            // computed English default, not the later client's language.
            let typed_value_error = matches!(
                error,
                ApiError::Form(
                    FormError::InvalidJson(_)
                        | FormError::ExpectedBoolean(_)
                        | FormError::ExpectedInteger(_)
                        | FormError::ExpectedIntegerItem(..)
                        | FormError::ExpectedList(_)
                )
            );
            let scheduled_value_error = matches!(
                error,
                ApiError::ScheduledParameter(
                    ParameterError::Json(_) | ParameterError::Integer(_) | ParameterError::Boolean
                )
            );
            let error_language = if scheduled_value_error
                || typed_value_error
                    && (matches!(
                        endpoint,
                        Endpoint::ChannelList | Endpoint::RealmLogo | Endpoint::UserTopics
                    ) || matches!(uri.path(), dm_pin::PATH | dm_pin::SESSION_PATH))
                || matches!(endpoint, Endpoint::UserTopics)
                    && matches!(error, ApiError::Form(FormError::TooLong(..)))
            {
                "en"
            } else {
                language
            };
            error_response(
                error,
                &state.locales,
                error_language,
                &headers,
                uri.path(),
                browser,
            )
        }
    };
    let response_headers = response.headers_mut();
    response_headers.insert(header::CONTENT_LANGUAGE, HeaderValue::from_static(language));
    if response_headers.contains_key(header::CACHE_CONTROL) {
        let expires = httpdate::fmt_http_date(SystemTime::now());
        response_headers.insert(
            header::EXPIRES,
            HeaderValue::try_from(expires).expect("HTTP date"),
        );
    }
    if let Some(limit) = rate_limit {
        limit.set_headers(response_headers);
    }
    if let Some(sessions) = browser_session {
        response_headers.insert(
            header::VARY,
            HeaderValue::from_static("Accept-Language, Cookie"),
        );
        if let Some(csrf) = sessions.refresh_csrf_cookie(&headers) {
            response_headers.append(header::SET_COOKIE, csrf);
        }
        if let Some(cookie) = renewed_session_cookie {
            response_headers.append(header::SET_COOKIE, cookie);
        } else if clear_session_cookie {
            response_headers.append(header::SET_COOKIE, sessions.delete_cookie_header());
        }
    }
    response
}

async fn presence_fields(
    state: &UserReads,
    database: &Client,
    user_id: i32,
    realm_id: i32,
    raw: &str,
) -> Result<String, ApiError> {
    use super::single_presence::{PathSelector, ReadOutcome, Timing, project, read};
    let pilot = state
        .presence_rehearsal
        .as_ref()
        .expect("presence route configured");
    let PathSelector::Selected(target) = pilot.selectors.classify(raw) else {
        return Err(ApiError::MissingTargetUser);
    };
    let clock = || {
        (pilot.clock)()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_err(|_| ApiError::DatabaseUnavailable)
    };
    let server_timestamp = clock()?.as_secs_f64();
    let row = match read(database, user_id, realm_id, target, pilot.group_limits).await? {
        ReadOutcome::Unknown => return Err(ApiError::MissingTargetUser),
        ReadOutcome::Bot => {
            return Err(ApiError::BadRequest(
                "Presence is not supported for bot users.",
            ));
        }
        ReadOutcome::Restricted => return Err(ApiError::BadRequest("Insufficient permission")),
        ReadOutcome::NoPresence => return Err(ApiError::NoPresenceData(raw.to_owned())),
        ReadOutcome::Unsupported => return Err(ApiError::DatabaseUnavailable),
        ReadOutcome::Present(row) => row,
    };
    let checked_at_seconds =
        i64::try_from(clock()?.as_secs()).map_err(|_| ApiError::DatabaseUnavailable)?;
    let timing = Timing {
        offset_seconds: pilot.offset_seconds,
        offline_threshold_seconds: pilot.offline_threshold_seconds,
        checked_at_seconds,
        server_timestamp,
    };
    let payload = project(&row, &timing).ok_or(ApiError::DatabaseUnavailable)?;
    let json = serde_json::to_string(&payload).expect("presence serializes to JSON");
    Ok(json[1..json.len() - 1].to_owned())
}

enum AssetReply {
    NotFound,
    Image(Vec<u8>),
    Redirect(HeaderValue),
}

async fn commit_profile_update(
    state: &UserReads,
    tx: tokio_postgres::Transaction<'_>,
    manifest: &api_key_write::CacheManifest,
    cache: &user_settings_write::UserCache,
    realm: i32,
    recipients: &[i32],
    event: serde_json::Value,
) -> Result<(), ApiError> {
    let activity = state
        .activity
        .as_ref()
        .expect("profile writes require RabbitMQ");
    let queues = activity
        .notification_queues(realm, recipients)
        .await
        .ok_or(ApiError::NotificationUnavailable)?;
    manifest
        .invalidate(cache)
        .await
        .map_err(ApiError::database_unavailable)?;
    tx.commit().await?;
    manifest
        .invalidate(cache)
        .await
        .map_err(ApiError::database_unavailable)?;
    activity
        .notify_queues(queues, event)
        .await
        .map_err(|error| {
            eprintln!("Could not confirm user profile change for realm {realm}: {error}");
            ApiError::NotificationUnavailable
        })
}

async fn channel_icon_reply(
    state: &UserReads,
    database: &Client,
    actor: Option<i32>,
    realm: i32,
    channel: Option<i64>,
    query: Option<&str>,
) -> Result<AssetReply, ApiError> {
    let channel = channel.ok_or(ApiError::InvalidChannelId)?;
    let policy = state
        .channel_icon_rehearsal
        .as_ref()
        .expect("channel icon policy configured");
    let form = Form::from_query(query).map_err(ApiError::Form)?;
    let version = form.value("v");
    let result = match actor {
        Some(actor) => {
            channel_icon::read_authenticated_icon(database, actor, realm, channel, version).await?
        }
        None => {
            channel_icon::read_spectator_icon(
                database,
                realm,
                channel,
                version,
                policy.server_public_streams,
            )
            .await?
        }
    };
    match result {
        IconSelection::NotFound => Ok(AssetReply::NotFound),
        IconSelection::InvalidChannel => Err(ApiError::InvalidChannelId),
        IconSelection::AuthenticationRequired => Err(ApiError::MissingAuthentication),
        IconSelection::Selected { key, .. } => {
            #[cfg(target_os = "linux")]
            {
                let policy = Arc::clone(policy);
                let bytes =
                    tokio::task::spawn_blocking(move || policy.local.read(realm, channel, &key))
                        .await
                        .map_err(ApiError::database_unavailable)?
                        .map_err(ApiError::database_unavailable)?;
                Ok(AssetReply::Image(bytes))
            }
            #[cfg(not(target_os = "linux"))]
            {
                let _ = key;
                Err(ApiError::DatabaseUnavailable)
            }
        }
    }
}

async fn directory_fields(
    state: &UserReads,
    database: &Client,
    actor: Option<i32>,
    realm: i32,
    query: Option<&str>,
) -> Result<String, ApiError> {
    let policy = state
        .directory_rehearsal
        .as_ref()
        .expect("directory pilot configured");
    let form = Form::from_query(query).map_err(ApiError::Form)?;
    let client_gravatar = form
        .json_bool("client_gravatar")
        .map_err(ApiError::Form)?
        .unwrap_or(true);
    let include_fields = form
        .json_bool("include_custom_profile_fields")
        .map_err(ApiError::Form)?
        .unwrap_or(false);
    let ids = user_directory::parse_user_ids(form.value("user_ids")).map_err(|error| {
        ApiError::Form(match error {
            UserIdsError::InvalidJson => FormError::InvalidJson("user_ids"),
            UserIdsError::ExpectedList => FormError::ExpectedList("user_ids"),
            UserIdsError::ExpectedInteger(index) => {
                FormError::ExpectedIntegerItem("user_ids", index)
            }
        })
    })?;
    let cards = user_directory::read_directory(
        database,
        DirectorySelection {
            actor,
            realm,
            ids: ids.as_deref(),
            partial: policy.partial,
            server_public_streams: policy.server_public_streams,
            include_fields,
            client_gravatar,
        },
        &policy.presentation,
    )
    .await
    .map_err(|error| match error {
        peer_profile_card::ReadError::Database(error) => ApiError::database_unavailable(error),
        _ => ApiError::DatabaseUnavailable,
    })?
    .ok_or(ApiError::MissingAuthentication)?;
    let body = serde_json::to_string(&cards).expect("directory serializes to JSON");
    let extra = ignored_parameters(
        &form,
        &[
            "client_gravatar",
            "include_custom_profile_fields",
            "user_ids",
            "client",
        ],
    );
    Ok(format!("\"members\":{body}{extra}"))
}

fn message_page_response(page: serde_json::Value, query: Option<&str>) -> Result<String, ApiError> {
    let form = Form::from_query(query).map_err(ApiError::Form)?;
    let extra = ignored_parameters(&form, message_fetch_read::FIELDS);
    let page = serde_json::to_string(&page).expect("message page serializes");
    let fields = &page[1..page.len() - 1];
    Ok(format!(
        "{{\"result\":\"success\",\"msg\":\"\",{fields}{extra}}}\n"
    ))
}

pub(super) fn ignored_parameters(form: &Form, processed: &[&str]) -> String {
    let ignored = form.ignored_parameters(processed);
    if ignored.is_empty() {
        return String::new();
    }
    let names = serde_json::to_string(&ignored).expect("parameter names serialize to JSON");
    format!(",\"ignored_parameters_unsupported\":{names}")
}

fn error_response(
    error: ApiError,
    locales: &Locales,
    language: &str,
    headers: &HeaderMap,
    path: &str,
    browser: bool,
) -> Response {
    if let ApiError::UnsupportedMethodOverride(endpoint) = error {
        let (allow, body) = match endpoint {
            Endpoint::AlertWords => (
                "GET, POST, DELETE, HEAD",
                "{\"result\":\"error\",\"msg\":\"Method Not Allowed\",\"allowed_methods\":[\"GET\",\"POST\",\"DELETE\",\"HEAD\"]}",
            ),
            Endpoint::Drafts
            | Endpoint::Attachments
            | Endpoint::AttachmentUrl
            | Endpoint::ThumbnailStatus
            | Endpoint::BotStorage
            | Endpoint::Bots
            | Endpoint::BotKey(_)
            | Endpoint::Linkifiers
            | Endpoint::RealmDomains
            | Endpoint::RealmUserDefaults
            | Endpoint::UserDeactivation(_)
            | Endpoint::UserReactivation
            | Endpoint::InviteResend
            | Endpoint::InviteCreate
            | Endpoint::MultiuseInviteWrite
            | Endpoint::GroupMetadataWrite
            | Endpoint::ApiKeyWrite(_)
            | Endpoint::GroupSubgroupsWrite
            | Endpoint::GroupDeactivateWrite
            | Endpoint::GroupCreateWrite
            | Endpoint::ChannelCreateWrite
            | Endpoint::ChannelIconUpload
            | Endpoint::ChannelMutationWrite(_)
            | Endpoint::RealmExportWrite
            | Endpoint::RealmExportDelete
            | Endpoint::BotSettingsWrite
            | Endpoint::RealmSettingsWrite
            | Endpoint::RealmAssetUpload
            | Endpoint::RealmAssetWrite
            | Endpoint::UserNameWrite
            | Endpoint::AvatarUpload
            | Endpoint::AvatarReset
            | Endpoint::AttachmentDelete
            | Endpoint::AttachmentUpload
            | Endpoint::GroupMembershipWrite
            | Endpoint::DeviceWrite
            | Endpoint::MessageContentWrite
            | Endpoint::MessageDeleteWrite
            | Endpoint::TopicDeleteWrite
            | Endpoint::OwnSubscriptionWrite(_)
            | Endpoint::PushTokenWrite
            | Endpoint::PushRegistrationWrite
            | Endpoint::RealmPlaygrounds
            | Endpoint::RealmEmojiUpload
            | Endpoint::RealmEmoji
            | Endpoint::CustomProfileFields
            | Endpoint::ProfileData
            | Endpoint::ChannelFolders
            | Endpoint::MessageRender
            | Endpoint::SendMessage
            | Endpoint::WelcomeMessage
            | Endpoint::MessageReport
            | Endpoint::UserCreate
            | Endpoint::BotCreate
            | Endpoint::SessionApiKey
            | Endpoint::MessageFlags
            | Endpoint::MessageFlagsNarrow
            | Endpoint::MarkChannelRead
            | Endpoint::UserSettings
            | Endpoint::ZCommand
            | Endpoint::ChannelId
            | Endpoint::BigBlueButtonLink
            | Endpoint::VideoCallCreate(_)
            | Endpoint::OAuthVideoCall(_)
            | Endpoint::EventRegister
            | Endpoint::RealmDeactivate
            | Endpoint::OnboardingWrite
            | Endpoint::PushTest
            | Endpoint::E2eePushTest
            | Endpoint::ChannelEmail(_)
            | Endpoint::ChannelTopics(_)
            | Endpoint::UserStatus(_)
            | Endpoint::OwnProfile
            | Endpoint::NumericPeerProfile(_)
            | Endpoint::EmailPeerProfile
            | Endpoint::UserDirectory
            | Endpoint::ChannelIcon(_)
            | Endpoint::RealmIcon
            | Endpoint::RealmLogo
            | Endpoint::SinglePresence
            | Endpoint::RealmPresence
            | Endpoint::PresencePing
            | Endpoint::Typing
            | Endpoint::OwnSubscriptions
            | Endpoint::SubscriptionSettings
            | Endpoint::SubscriptionStatus(..)
            | Endpoint::SubscribedChannels(_)
            | Endpoint::ChannelMembers(_)
            | Endpoint::ChannelDetails(_)
            | Endpoint::ChannelList
            | Endpoint::ReadReceipts(_)
            | Endpoint::MessageInteraction
            | Endpoint::DefaultChannels
            | Endpoint::MutedUsers
            | Endpoint::MessageHistory(..)
            | Endpoint::ReadMessage(_)
            | Endpoint::NarrowMatches
            | Endpoint::FetchMessages
            | Endpoint::MessageSummary
            | Endpoint::SelfHostedBilling { .. }
            | Endpoint::ExportConsents
            | Endpoint::RealmExports
            | Endpoint::InvitationList
            | Endpoint::UserGroups
            | Endpoint::UserTopics
            | Endpoint::GroupDetail(..)
            | Endpoint::GroupMembership(..)
            | Endpoint::ScheduledMessages
            | Endpoint::Reminders => {
                unreachable!("endpoints without a Rust POST do not override methods")
            }
            Endpoint::SavedSnippets | Endpoint::NavigationViews => (
                "GET, POST, HEAD",
                "{\"result\":\"error\",\"msg\":\"Method Not Allowed\",\"allowed_methods\":[\"GET\",\"POST\",\"HEAD\"]}",
            ),
        };
        return (
            StatusCode::METHOD_NOT_ALLOWED,
            [
                (header::ALLOW, allow),
                (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                (header::VARY, "Accept-Language, Cookie"),
                (header::CACHE_CONTROL, NEVER_CACHE),
            ],
            body,
        )
            .into_response();
    }
    if matches!(error, ApiError::MissingAuthentication) && prefers_html(headers) {
        let query = form_urlencoded::Serializer::new(String::new())
            .append_pair("next", path)
            .finish();
        let location = format!("/login/?{query}");
        return (
            StatusCode::FOUND,
            [
                (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                (header::LOCATION, location.as_str()),
                (header::VARY, "Accept-Language, Cookie"),
            ],
            "",
        )
            .into_response();
    }
    let (status, code, message) = match error {
        ApiError::InvalidVideoProvider(_) => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "Invalid video_chat_provider {video_chat_provider}",
        ),
        ApiError::VideoCall(_, ref why) => (StatusCode::BAD_REQUEST, "BAD_REQUEST", why.message()),
        ApiError::PushTest(ref why) => (why.status(), why.code(), why.message()),
        ApiError::E2eePushTest(ref why) => why.details(),
        ApiError::OAuthVideoCall(_, ref why) => {
            (StatusCode::BAD_REQUEST, why.code(), why.message())
        }
        ApiError::Csrf(_) => (StatusCode::FORBIDDEN, "CSRF_FAILED", "CSRF error: {reason}"),
        ApiError::MissingAuthentication => (
            StatusCode::UNAUTHORIZED,
            "UNAUTHORIZED",
            "Not logged in: API authentication or user session required",
        ),
        ApiError::Unauthorized(message) => (StatusCode::UNAUTHORIZED, "UNAUTHORIZED", message),
        ApiError::BadRequest(message)
        | ApiError::InvalidNavigationView(message)
        | ApiError::RealmSettingError(message) => (StatusCode::BAD_REQUEST, "BAD_REQUEST", message),
        ApiError::InvalidStatusEmoji(ref error) => {
            (StatusCode::BAD_REQUEST, "BAD_REQUEST", error.message())
        }
        ApiError::CannotMuteSelf => (StatusCode::BAD_REQUEST, "BAD_REQUEST", "Cannot mute self"),
        ApiError::UserAlreadyMuted => {
            (StatusCode::BAD_REQUEST, "BAD_REQUEST", "User already muted")
        }
        ApiError::UserNotMuted => (StatusCode::BAD_REQUEST, "BAD_REQUEST", "User is not muted"),
        ApiError::MessageCacheUnavailable => (
            StatusCode::SERVICE_UNAVAILABLE,
            "BAD_REQUEST",
            "Message cache unavailable",
        ),
        ApiError::PreviousMessageContentMismatch => (
            StatusCode::BAD_REQUEST,
            "EXPECTATION_MISMATCH",
            "'{field_name}' value does not match the expected value.",
        ),
        ApiError::ReactionAlreadyExists => (
            StatusCode::BAD_REQUEST,
            "REACTION_ALREADY_EXISTS",
            "Reaction already exists.",
        ),
        ApiError::ReactionDoesNotExist => (
            StatusCode::BAD_REQUEST,
            "REACTION_DOES_NOT_EXIST",
            "Reaction doesn't exist.",
        ),
        ApiError::MutedUserCacheUnavailable => (
            StatusCode::SERVICE_UNAVAILABLE,
            "BAD_REQUEST",
            "Muted user cache unavailable",
        ),
        ApiError::InvalidMessage => (StatusCode::BAD_REQUEST, "BAD_REQUEST", "Invalid message(s)"),
        ApiError::MissingBot => (StatusCode::BAD_REQUEST, "BAD_REQUEST", "No such bot"),
        ApiError::MissingProfileField(_) => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "Field id {id} not found.",
        ),
        ApiError::MessageHistoryDisabled => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "Message edit history is disabled in this organization",
        ),
        ApiError::ReadReceiptsDisabled => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "Read receipts are disabled in this organization.",
        ),
        ApiError::ChannelListMissingBotOwner | ApiError::MessageSummaryFailed => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "",
            "Internal server error",
        ),
        ApiError::InvalidChannelId => {
            (StatusCode::BAD_REQUEST, "BAD_REQUEST", "Invalid channel ID")
        }
        ApiError::SubscriptionRequired(_) => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "Not subscribed to channel ID {channel_id}",
        ),
        ApiError::MissingReadTopic(_) => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "No such topic '{topic}'",
        ),
        ApiError::PublicSubscribersUnavailable => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "Subscriber data is not available for this channel",
        ),
        ApiError::PrivateSubscribersUnavailable => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "Unable to retrieve subscribers for private channel",
        ),
        ApiError::InvalidChannelName(_) => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "Invalid channel name '{channel_name}'",
        ),
        ApiError::AttachmentMissing => (
            StatusCode::NOT_FOUND,
            "BAD_REQUEST",
            "This file does not exist or has been deleted.",
        ),
        ApiError::AttachmentForbidden => (
            StatusCode::FORBIDDEN,
            "BAD_REQUEST",
            "You are not authorized to view this file.",
        ),
        ApiError::AdministratorRequired => (
            StatusCode::BAD_REQUEST,
            "UNAUTHORIZED_PRINCIPAL",
            "Must be an organization administrator",
        ),
        ApiError::RealmOwnerRequired => (
            StatusCode::BAD_REQUEST,
            "UNAUTHORIZED_PRINCIPAL",
            "Must be an organization owner",
        ),
        ApiError::RealmDomainDuplicate(_) => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "The domain {domain} is already a part of your organization.",
        ),
        ApiError::RealmDomainMissing(_) => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "No entry found for domain {domain}.",
        ),
        ApiError::RealmPlaygroundDuplicate => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "Realm playground with this Realm, Pygments language and Name already exists.",
        ),
        ApiError::LinkifierDuplicatePattern => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "Realm filter with this Realm and Pattern already exists.",
        ),
        ApiError::LinkifierCacheUnavailable => (
            StatusCode::SERVICE_UNAVAILABLE,
            "SERVICE_UNAVAILABLE",
            "Linkifier cache unavailable",
        ),
        ApiError::RealmEmojiCacheUnavailable => (
            StatusCode::SERVICE_UNAVAILABLE,
            "SERVICE_UNAVAILABLE",
            "Realm emoji cache unavailable",
        ),
        ApiError::UserSettingsCacheUnavailable => (
            StatusCode::SERVICE_UNAVAILABLE,
            "SERVICE_UNAVAILABLE",
            "User settings cache unavailable",
        ),
        ApiError::InvitationBot => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "This endpoint does not accept bot requests.",
        ),
        ApiError::UserGroupGuest => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "Not allowed for guest users",
        ),
        ApiError::InvalidUserGroup => {
            (StatusCode::BAD_REQUEST, "BAD_REQUEST", "Invalid user group")
        }
        ApiError::DeactivatedUserGroup => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "User group is deactivated.",
        ),
        ApiError::InvalidSubscriberMode => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "Invalid include_subscribers",
        ),
        ApiError::MissingTargetUser => (StatusCode::BAD_REQUEST, "BAD_REQUEST", "No such user"),
        ApiError::NoPresenceData(_) => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "No presence data for {user_id_or_email}",
        ),
        ApiError::DeactivatedTargetUser => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "User is deactivated",
        ),
        ApiError::RestrictedTargetUser => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "Insufficient permission",
        ),
        ApiError::DeactivatedUser => (
            StatusCode::UNAUTHORIZED,
            "USER_DEACTIVATED",
            "Account is deactivated",
        ),
        ApiError::DeactivatedRealm => (
            StatusCode::UNAUTHORIZED,
            "REALM_DEACTIVATED",
            "This organization has been deactivated",
        ),
        ApiError::InvalidHost => (StatusCode::BAD_REQUEST, "BAD_REQUEST", "Invalid host"),
        ApiError::DatabaseUnavailable => (
            StatusCode::SERVICE_UNAVAILABLE,
            "SERVICE_UNAVAILABLE",
            "Database unavailable",
        ),
        ApiError::RateLimiterUnavailable => (
            StatusCode::SERVICE_UNAVAILABLE,
            "SERVICE_UNAVAILABLE",
            "Rate limiter unavailable",
        ),
        ApiError::ActivityUnavailable => (
            StatusCode::SERVICE_UNAVAILABLE,
            "SERVICE_UNAVAILABLE",
            "Activity service unavailable",
        ),
        ApiError::NotificationUnavailable => (
            StatusCode::SERVICE_UNAVAILABLE,
            "SERVICE_UNAVAILABLE",
            "Notification service unavailable",
        ),
        ApiError::AlertWordCacheUnavailable => (
            StatusCode::SERVICE_UNAVAILABLE,
            "SERVICE_UNAVAILABLE",
            "Alert-word cache unavailable",
        ),
        ApiError::ScheduledParameter(ParameterError::Type) => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "Invalid {var_name}: {msg}",
        ),
        ApiError::InvalidTopicVisibilityPolicy => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "Invalid {var_name}: {msg}",
        ),
        ApiError::ScheduledParameter(ParameterError::TopicAliases) => (
            StatusCode::BAD_REQUEST,
            "REQUEST_CONFUSING_VAR",
            "Can't decide between '{var_name1}' and '{var_name2}' arguments",
        ),
        ApiError::Form(FormError::InvalidJson(_))
        | ApiError::ScheduledParameter(ParameterError::Json(_)) => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "{var_name} is not valid JSON",
        ),
        ApiError::Form(FormError::ExpectedInteger(_) | FormError::ExpectedIntegerItem(..))
        | ApiError::ScheduledParameter(ParameterError::Integer(_)) => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "{var_name} is not an integer",
        ),
        ApiError::Form(FormError::ExpectedList(_)) => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "{var_name} is not a list",
        ),
        ApiError::Form(FormError::ExpectedBoolean(_))
        | ApiError::ScheduledParameter(ParameterError::Boolean) => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "{var_name} is not a boolean",
        ),
        ApiError::Form(FormError::ExpectedDict(_)) => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "{var_name} is not a dict",
        ),
        ApiError::Form(FormError::ExpectedString(..) | FormError::ExpectedDictString(..)) => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "{var_name} is not a string",
        ),
        ApiError::Form(FormError::Missing(_))
        | ApiError::ScheduledParameter(ParameterError::Missing(_)) => (
            StatusCode::BAD_REQUEST,
            "REQUEST_VARIABLE_MISSING",
            "Missing '{var_name}' argument",
        ),
        ApiError::Form(FormError::Blank(_)) => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "{var_name} cannot be blank",
        ),
        ApiError::Form(FormError::TooLong(..) | FormError::ItemTooLong(..)) => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "{var_name} is too long (limit: {max_length} characters)",
        ),
        ApiError::Form(FormError::Malformed) => {
            (StatusCode::BAD_REQUEST, "BAD_REQUEST", "Malformed payload")
        }
        ApiError::UnsupportedMethodOverride(_) => unreachable!("override handled above"),
        ApiError::DraftSyncDisabled => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "User has disabled synchronizing drafts.",
        ),
        ApiError::DmConversationNotFound => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "No such direct message conversation.",
        ),
        ApiError::BotRequired => (
            StatusCode::BAD_REQUEST,
            "PERMISSION_DENIED",
            "Must be a bot user",
        ),
        ApiError::BotStorageKeyNotFound => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "Key does not exist.",
        ),
        ApiError::BotStorageLimitExceeded { .. } => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "Request exceeds storage limit by {excess} characters. The limit is {limit} characters.",
        ),
        ApiError::DraftNotFound => (StatusCode::NOT_FOUND, "BAD_REQUEST", "Draft does not exist"),
        ApiError::DraftSchema(ref error) => {
            (StatusCode::BAD_REQUEST, "BAD_REQUEST", error.template())
        }
        ApiError::DraftWrite(ref error) => error.response(),
        ApiError::ScheduledJobNotFound(JobKind::Reminder) => (
            StatusCode::NOT_FOUND,
            "BAD_REQUEST",
            "Reminder does not exist",
        ),
        ApiError::ScheduledJobNotFound(JobKind::Message) => (
            StatusCode::NOT_FOUND,
            "BAD_REQUEST",
            "Scheduled message does not exist",
        ),
        ApiError::ScheduledChannel(ref reason) => (
            StatusCode::BAD_REQUEST,
            match reason {
                ChannelError::Missing(_) => "STREAM_DOES_NOT_EXIST",
                ChannelError::ChannelWildcard => "STREAM_WILDCARD_MENTION_NOT_ALLOWED",
                ChannelError::TopicWildcard => "TOPIC_WILDCARD_MENTION_NOT_ALLOWED",
                _ => "BAD_REQUEST",
            },
            match reason {
                ChannelError::ChannelWildcard => {
                    "You do not have permission to use channel wildcard mentions in this channel."
                }
                ChannelError::TopicWildcard => {
                    "You do not have permission to use topic wildcard mentions in this topic."
                }
                ChannelError::Missing(_) => "Channel with ID '{stream_id}' does not exist",
                ChannelError::Posting => "You do not have permission to post in this channel.",
                ChannelError::TopicCreation => {
                    "You do not have permission to create new topics in this channel."
                }
                ChannelError::Inaccessible(_) => {
                    "Not authorized to send to channel '{channel_name}'"
                }
                ChannelError::InvalidTopic(_) => {
                    "Invalid character in topic, at position {position}!"
                }
                ChannelError::TopicPolicy { empty: true, .. } => {
                    "Sending messages to the {empty_topic_display_name} is not allowed in this channel."
                }
                ChannelError::TopicPolicy { empty: false, .. } => {
                    "Only the {empty_topic_display_name} topic is allowed in this channel."
                }
            },
        ),
        ApiError::ScheduledBadRequest(reason) => (StatusCode::BAD_REQUEST, "BAD_REQUEST", reason),
        ApiError::ScheduledInvalidUser(_) => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "Invalid user ID {user_id}",
        ),
        ApiError::ScheduledGroupMentionDenied(_) => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "You are not allowed to mention user group '{user_group_name}'.",
        ),
        ApiError::ScheduledDeactivatedUser(_) => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "'{email}' is no longer using Zulip.",
        ),
        ApiError::ScheduledMessageAlreadySent => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "Scheduled message was already sent",
        ),
        ApiError::ScheduledDeliveryTimeNotInFuture => (
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "Scheduled delivery time must be in the future.",
        ),
        ApiError::NavigationViewNotFound => (
            StatusCode::NOT_FOUND,
            "BAD_REQUEST",
            "Navigation view does not exist.",
        ),
        ApiError::SnippetNotFound => (
            StatusCode::NOT_FOUND,
            "BAD_REQUEST",
            "Saved snippet does not exist.",
        ),
        ApiError::RateLimited(_) => (
            StatusCode::TOO_MANY_REQUESTS,
            "RATE_LIMIT_HIT",
            "API usage exceeded rate limit; see https://zulip.com/api/http-headers#rate-limiting-response-headers",
        ),
    };
    let translated = locales.gettext(language, message);
    let message = match &error {
        ApiError::InvalidVideoProvider(id) => {
            translated.replace("{video_chat_provider}", &id.to_string())
        }
        ApiError::VideoCall(provider, why) => why.render(translated, *provider),
        ApiError::PushTest(why) => why.render(translated),
        ApiError::E2eePushTest(push_e2ee_test::Failure::Client(message)) => message.clone(),
        ApiError::OAuthVideoCall(provider, _) => {
            translated.replace("{provider_name}", provider.name())
        }
        ApiError::MissingProfileField(id) => translated.replace("{id}", &id.to_string()),
        ApiError::SubscriptionRequired(id) => translated.replace("{channel_id}", &id.to_string()),
        ApiError::MissingReadTopic(topic) => translated.replace("{topic}", topic),
        ApiError::InvalidStatusEmoji(InvalidEmoji::Unknown(name)) => {
            translated.replace("{emoji_name}", name)
        }
        ApiError::NoPresenceData(raw) => translated.replace("{user_id_or_email}", raw),
        ApiError::Csrf(reason) => translated.replace("{reason}", reason),
        ApiError::ScheduledInvalidUser(id) => translated.replace("{user_id}", &id.to_string()),
        ApiError::ScheduledDeactivatedUser(email) => translated.replace("{email}", email),
        ApiError::ScheduledGroupMentionDenied(name) => {
            translated.replace("{user_group_name}", name)
        }
        ApiError::RealmDomainDuplicate(domain) | ApiError::RealmDomainMissing(domain) => {
            translated.replace("{domain}", domain)
        }
        ApiError::InvalidChannelName(name)
        | ApiError::ScheduledChannel(ChannelError::Inaccessible(name)) => {
            translated.replace("{channel_name}", name)
        }
        ApiError::ScheduledChannel(ChannelError::InvalidTopic(position)) => {
            translated.replace("{position}", &position.to_string())
        }
        ApiError::ScheduledChannel(ChannelError::Missing(id)) => {
            translated.replace("{stream_id}", &id.to_string())
        }
        ApiError::ScheduledChannel(ChannelError::TopicPolicy {
            sender_language, ..
        }) => translated.replace(
            "{empty_topic_display_name}",
            locales.gettext(sender_language, "general chat"),
        ),
        ApiError::DraftSchema(error) => error.format(translated),
        ApiError::DraftWrite(error) => error.format(translated),
        ApiError::ScheduledParameter(ParameterError::Type) => {
            translated.replace("{var_name}", "type").replace(
                "{msg}",
                &format!(
                    "Value error, {}",
                    locales.gettext(language, "Not in the list of possible values")
                ),
            )
        }
        ApiError::InvalidTopicVisibilityPolicy => translated
            .replace("{var_name}", "visibility_policy")
            .replace(
                "{msg}",
                &format!(
                    "Value error, {}",
                    locales.gettext(language, "Not in the list of possible values")
                ),
            ),
        ApiError::ScheduledParameter(ParameterError::TopicAliases) => translated
            .replace("{var_name1}", "topic")
            .replace("{var_name2}", "subject"),
        ApiError::ScheduledParameter(ParameterError::Boolean) => {
            translated.replace("{var_name}", "read_by_sender")
        }
        ApiError::ScheduledParameter(
            ParameterError::Missing(name)
            | ParameterError::Json(name)
            | ParameterError::Integer(name),
        )
        | ApiError::Form(
            FormError::Missing(name)
            | FormError::Blank(name)
            | FormError::InvalidJson(name)
            | FormError::ExpectedBoolean(name)
            | FormError::ExpectedInteger(name)
            | FormError::ExpectedList(name)
            | FormError::ExpectedDict(name),
        ) => translated.replace("{var_name}", name),
        ApiError::Form(
            FormError::ExpectedString(name, index) | FormError::ExpectedIntegerItem(name, index),
        ) => translated.replace("{var_name}", &format!("{name}[{index}]")),
        ApiError::Form(FormError::ExpectedDictString(name, key)) => {
            translated.replace("{var_name}", &format!("{name}[{key}]"))
        }
        ApiError::BotStorageLimitExceeded { excess, limit } => message
            .replace("{excess}", &excess.to_string())
            .replace("{limit}", &limit.to_string()),
        ApiError::PreviousMessageContentMismatch => {
            translated.replace("{field_name}", "prev_content_sha256")
        }
        ApiError::Form(FormError::ItemTooLong(name, index, length)) => translated
            .replace("{var_name}", &format!("{name}[{index}]"))
            .replace("{max_length}", &length.to_string()),
        ApiError::Form(FormError::TooLong(name, length)) => translated
            .replace("{var_name}", name)
            .replace("{max_length}", &length.to_string()),
        _ => translated.to_owned(),
    };
    let message = serde_json::to_string(&message).expect("strings can serialize to JSON");
    let details = match &error {
        ApiError::PreviousMessageContentMismatch => {
            r#","field_name":"prev_content_sha256""#.to_owned()
        }
        ApiError::RealmPlaygroundDuplicate | ApiError::LinkifierDuplicatePattern => {
            format!(",\"errors\":{{\"__all__\":[{message}]}}")
        }
        ApiError::ScheduledChannel(ChannelError::Missing(id)) => format!(",\"stream_id\":{id}"),
        ApiError::ScheduledChannel(ChannelError::TopicPolicy {
            sender_language, ..
        }) => {
            let name = serde_json::to_string(locales.gettext(sender_language, "general chat"))
                .expect("strings can serialize to JSON");
            format!(",\"empty_topic_display_name\":{name}")
        }
        ApiError::ScheduledParameter(ParameterError::TopicAliases) => {
            r#","var_name1":"topic","var_name2":"subject""#.to_owned()
        }
        ApiError::Form(FormError::Missing(name))
        | ApiError::ScheduledParameter(ParameterError::Missing(name)) => {
            format!(",\"var_name\":\"{name}\"")
        }
        ApiError::Csrf(reason) => {
            let reason = serde_json::to_string(reason).expect("strings can serialize to JSON");
            format!(",\"reason\":{reason}")
        }
        _ => String::new(),
    };
    let (extra, vary) = match error {
        ApiError::RateLimited(seconds) => {
            (format!(",\"retry-after\":{seconds:?}"), "Accept-Language")
        }
        ApiError::ChannelListMissingBotOwner
        | ApiError::VideoCall(..)
        | ApiError::OAuthVideoCall(..)
        | ApiError::PushTest(_)
        | ApiError::E2eePushTest(_)
            if browser =>
        {
            (String::new(), "Accept-Language, Cookie")
        }
        ApiError::VideoCall(..)
        | ApiError::OAuthVideoCall(..)
        | ApiError::PushTest(_)
        | ApiError::E2eePushTest(_)
        | ApiError::Form(_)
        | ApiError::InvalidStatusEmoji(_)
        | ApiError::SnippetNotFound
        | ApiError::InvalidNavigationView(_)
        | ApiError::InvalidChannelName(_)
        | ApiError::InvalidChannelId
        | ApiError::SubscriptionRequired(_)
        | ApiError::MissingReadTopic(_)
        | ApiError::ChannelListMissingBotOwner
        | ApiError::InvalidMessage
        | ApiError::PreviousMessageContentMismatch
        | ApiError::ReactionAlreadyExists
        | ApiError::ReactionDoesNotExist
        | ApiError::CannotMuteSelf
        | ApiError::UserAlreadyMuted
        | ApiError::UserNotMuted
        | ApiError::MessageHistoryDisabled
        | ApiError::ReadReceiptsDisabled
        | ApiError::AdministratorRequired
        | ApiError::RealmOwnerRequired
        | ApiError::RealmDomainDuplicate(_)
        | ApiError::RealmDomainMissing(_)
        | ApiError::RealmPlaygroundDuplicate
        | ApiError::RealmSettingError(_)
        | ApiError::InvalidVideoProvider(_)
        | ApiError::MissingProfileField(_)
        | ApiError::LinkifierDuplicatePattern
        | ApiError::PublicSubscribersUnavailable
        | ApiError::PrivateSubscribersUnavailable
        | ApiError::NavigationViewNotFound
        | ApiError::DraftSyncDisabled
        | ApiError::DmConversationNotFound
        | ApiError::UserGroupGuest
        | ApiError::InvitationBot
        | ApiError::InvalidUserGroup
        | ApiError::DeactivatedUserGroup
        | ApiError::MissingTargetUser
        | ApiError::MissingBot
        | ApiError::DeactivatedTargetUser
        | ApiError::RestrictedTargetUser
        | ApiError::BotRequired
        | ApiError::BotStorageKeyNotFound
        | ApiError::BotStorageLimitExceeded { .. }
        | ApiError::DraftNotFound
        | ApiError::DraftSchema(_)
        | ApiError::DraftWrite(_)
        | ApiError::ScheduledChannel(_)
        | ApiError::ScheduledBadRequest(_)
        | ApiError::ScheduledParameter(_)
        | ApiError::ScheduledInvalidUser(_)
        | ApiError::ScheduledDeactivatedUser(_)
        | ApiError::ScheduledGroupMentionDenied(_)
        | ApiError::ScheduledMessageAlreadySent
        | ApiError::ScheduledDeliveryTimeNotInFuture
        | ApiError::ScheduledJobNotFound(_) => (String::new(), "Accept-Language"),
        _ => (String::new(), "Accept-Language, Cookie"),
    };
    let mut response = (
        status,
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::VARY, vary),
        ],
        if matches!(error, ApiError::ChannelListMissingBotOwner) {
            format!("{{\"result\":\"error\",\"msg\":{message}}}\n")
        } else {
            format!(
                "{{\"result\":\"error\",\"msg\":{message}{details},\"code\":\"{code}\"{extra}}}\n"
            )
        },
    )
        .into_response();
    if matches!(error, ApiError::Csrf(_)) {
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static(NEVER_CACHE));
    }
    if matches!(
        error,
        ApiError::MissingAuthentication | ApiError::Unauthorized(_)
    ) {
        response.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static(if browser {
                "Session realm=\"zulip\""
            } else {
                "Basic realm=\"zulip\""
            }),
        );
    }
    if let ApiError::RateLimited(seconds) = error {
        let retry = format!("{seconds:?}");
        let retry = if let Some((mantissa, exponent)) = retry.split_once('e') {
            format!(
                "{mantissa}e{:+03}",
                exponent.parse::<i32>().expect("float exponent")
            )
        } else {
            retry
        };
        response.headers_mut().insert(
            header::RETRY_AFTER,
            HeaderValue::try_from(retry).expect("numeric retry delay"),
        );
    }
    response
}
