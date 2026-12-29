use std::env;
use std::error::Error;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, BufRead, Write};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};

use tempfile::NamedTempFile;

#[path = "zulip-db/analytics.rs"]
mod analytics;
#[path = "zulip-db/archive.rs"]
mod archive;
#[path = "zulip-db/attachments.rs"]
mod attachments;
#[path = "zulip-db/export_snapshot.rs"]
mod export_snapshot;
#[path = "zulip-db/first_realm.rs"]
mod first_realm;
#[path = "zulip-db/import_conversations.rs"]
mod import_conversations;
#[path = "zulip-db/import_directory.rs"]
mod import_directory;
#[path = "zulip-db/import_media.rs"]
mod import_media;
#[path = "zulip-db/import_s3.rs"]
mod import_s3;
#[path = "zulip-db/import_system_groups.rs"]
mod import_system_groups;
#[path = "zulip-db/import_uploads.rs"]
mod import_uploads;
#[path = "zulip-db/initialize.rs"]
mod initialize;
#[path = "zulip-db/local_files.rs"]
mod local_files;
#[path = "zulip-db/messages.rs"]
mod messages;
#[path = "zulip-db/password.rs"]
mod password;
#[path = "zulip-db/public_realm.rs"]
mod public_realm;
#[path = "zulip-db/realm.rs"]
mod realm;
#[path = "zulip-db/realm_accounts.rs"]
mod realm_accounts;
#[path = "zulip-db/realm_import.rs"]
mod realm_import;
#[path = "zulip-db/realm_media.rs"]
mod realm_media;
#[path = "zulip-db/realm_settings.rs"]
mod realm_settings;
#[path = "zulip-db/s3.rs"]
mod s3;
#[path = "zulip-db/scim.rs"]
mod scim;
#[path = "zulip-db/site.rs"]
mod site;
#[path = "zulip-db/slack_activity.rs"]
mod slack_activity;
#[path = "zulip-db/slack_archive.rs"]
mod slack_archive;
#[path = "zulip-db/slack_conversations.rs"]
mod slack_conversations;
#[path = "zulip-db/slack_media.rs"]
mod slack_media;
#[path = "zulip-db/slack_messages.rs"]
mod slack_messages;
#[path = "zulip-db/slack_profile_fields.rs"]
mod slack_profile_fields;
#[path = "zulip-db/slack_profiles.rs"]
mod slack_profiles;
#[path = "zulip-db/slack_threads.rs"]
mod slack_threads;
#[path = "zulip-db/subscriber_counts.rs"]
mod subscriber_counts;
#[path = "zulip-db/table_export.rs"]
mod table_export;
#[path = "zulip-db/upgrade_attachment_images.rs"]
mod upgrade_attachment_images;
#[path = "zulip-db/upgrade_audit_metadata.rs"]
mod upgrade_audit_metadata;
#[path = "zulip-db/upgrade_avatar_copy.rs"]
mod upgrade_avatar_copy;
#[path = "zulip-db/upgrade_emoji.rs"]
mod upgrade_emoji;
#[path = "zulip-db/upgrade_emoji_copy.rs"]
mod upgrade_emoji_copy;
#[path = "zulip-db/upgrade_emoji_metadata.rs"]
mod upgrade_emoji_metadata;
#[path = "zulip-db/upgrade_realm_identity.rs"]
mod upgrade_realm_identity;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const USAGE: &str = "Usage:
  PGDATABASE=NAME zulip-db initialize
  PGDATABASE=NAME zulip-db initialize-server
  PGDATABASE=NAME zulip-db create-first-realm HOST REALM_NAME OWNER_EMAIL OWNER_NAME PASSWORD_FILE
  PGDATABASE=NAME zulip-db set-user-password REALM_SUBDOMAIN DELIVERY_EMAIL PASSWORD_FILE
  PGDATABASE=NAME zulip-db backup ARCHIVE
  PGDATABASE=NAME zulip-db backup-stdout
  PGDATABASE=NAME zulip-db restore ARCHIVE_OR_DIRECTORY
  PGDATABASE=NAME zulip-db restore-empty ARCHIVE_OR_DIRECTORY
  PGDATABASE=NAME zulip-db backup-site ARCHIVE SETTINGS_DIR UPLOADS_DIR
  zulip-db unpack-site ARCHIVE NEW_DIRECTORY
  zulip-db unpack-slack-export ZIP NEW_DIRECTORY
  zulip-db plan-slack-profile-fields < SLACK_PROFILE_FIELDS_JSON
  zulip-db select-slack-emojis < EMOJI_ENTRIES_JSON
  zulip-db check-slack-uploads UPLOAD_DIRECTORY < UPLOAD_PATHS_JSON
  zulip-db plan-slack-profiles < SLACK_PROFILES_JSON
  zulip-db summarize-slack-threads EXTRACTED_DIRECTORY < THREAD_INPUT_JSON
  zulip-db classify-slack-activity EXTRACTED_DIRECTORY < ACTIVITY_JSON
  zulip-db plan-slack-conversations EXTRACTED_DIRECTORY < SLACK_TO_ZULIP_USERS_JSON
  zulip-db read-slack-export-day EXTRACTED_DIRECTORY DAY_FILE < CONVERSATIONS_JSON
  zulip-db render-slack-attachments < SLACK_MESSAGE_JSON
  zulip-db render-slack-blocks < SLACK_MESSAGE_JSON
  zulip-db convert-slack-text < REQUESTS_JSONL
  zulip-db unpack-local-site ARCHIVE NEW_DIRECTORY
  zulip-db pack-realm EXPORT_DIRECTORY ARCHIVE
  zulip-db unpack-realm ARCHIVE NEW_DIRECTORY
  PGDATABASE=NAME zulip-db export-public-realm REALM_SUBDOMAIN LOCAL_FILES_DIR LOCAL_AVATARS_DIR AVATAR_SALT_FILE NEW_ARCHIVE
  PGDATABASE=NAME zulip-db export-consented-realm REALM_SUBDOMAIN LOCAL_FILES_DIR LOCAL_AVATARS_DIR AVATAR_SALT_FILE NEW_ARCHIVE
  PGDATABASE=NAME zulip-db export-full-realm REALM_SUBDOMAIN LOCAL_FILES_DIR LOCAL_AVATARS_DIR AVATAR_SALT_FILE NEW_ARCHIVE
  PGDATABASE=NAME zulip-db export-public-realm-s3 REALM_SUBDOMAIN UPLOADS_BUCKET AVATARS_BUCKET AVATAR_SALT_FILE NEW_ARCHIVE
  PGDATABASE=NAME zulip-db export-consented-realm-s3 REALM_SUBDOMAIN UPLOADS_BUCKET AVATARS_BUCKET AVATAR_SALT_FILE NEW_ARCHIVE
  PGDATABASE=NAME zulip-db export-full-realm-s3 REALM_SUBDOMAIN UPLOADS_BUCKET AVATARS_BUCKET AVATAR_SALT_FILE NEW_ARCHIVE
  PGDATABASE=NAME zulip-db export-public-messages REALM_SUBDOMAIN NEW_DIRECTORY
  PGDATABASE=NAME zulip-db export-consented-messages REALM_SUBDOMAIN NEW_DIRECTORY
  PGDATABASE=NAME zulip-db export-full-messages REALM_SUBDOMAIN NEW_DIRECTORY
  PGDATABASE=NAME zulip-db export-public-content REALM_SUBDOMAIN LOCAL_FILES_DIR NEW_DIRECTORY
  PGDATABASE=NAME zulip-db export-consented-content REALM_SUBDOMAIN LOCAL_FILES_DIR NEW_DIRECTORY
  PGDATABASE=NAME zulip-db export-full-content REALM_SUBDOMAIN LOCAL_FILES_DIR NEW_DIRECTORY
  PGDATABASE=NAME zulip-db export-public-content-s3 REALM_SUBDOMAIN UPLOADS_BUCKET NEW_DIRECTORY
  PGDATABASE=NAME zulip-db export-public-accounts REALM_SUBDOMAIN NEW_FILE
  PGDATABASE=NAME zulip-db export-consented-accounts REALM_SUBDOMAIN NEW_FILE
  PGDATABASE=NAME zulip-db export-full-accounts REALM_SUBDOMAIN NEW_FILE
  PGDATABASE=NAME zulip-db export-realm-analytics REALM_SUBDOMAIN NEW_FILE
  PGDATABASE=NAME zulip-db export-realm-settings REALM_SUBDOMAIN NEW_FILE [--scope=consent|--scope=full]
  PGDATABASE=NAME zulip-db export-realm-media REALM_SUBDOMAIN LOCAL_AVATARS_DIR AVATAR_SALT_FILE NEW_DIRECTORY
  PGDATABASE=NAME zulip-db export-realm-migration-status
  PGDATABASE=NAME zulip-db export-scim-reads-policy BASE_HTTPS_ORIGIN REALM_SUBDOMAIN CLIENT_NAME NAME_FORMATTED [--user-creation] [--user-lifecycle] [--group-writes] [--user-name-notifications] [--user-role-changes] [--user-email-changes] [--custom-profile-fields=JSON] TOKEN_FILE
  PGDATABASE=NAME zulip-db check-realm-import EXPORT_DIRECTORY
  zulip-db check-realm-import EXPORT_DIRECTORY SERVER_MIGRATION_STATUS
  PGDATABASE=NAME zulip-db import-public-realm DESTINATION_SUBDOMAIN EXPORT_DIRECTORY [LOCAL_FILES_DIR [LOCAL_AVATARS_DIR AVATAR_SALT_FILE]]
  PGDATABASE=NAME zulip-db import-private-realm DESTINATION_SUBDOMAIN EXPORT_DIRECTORY [LOCAL_FILES_DIR [LOCAL_AVATARS_DIR AVATAR_SALT_FILE]]
  PGDATABASE=NAME zulip-db import-public-realm-s3 DESTINATION_SUBDOMAIN EXPORT_DIRECTORY UPLOADS_BUCKET AVATARS_BUCKET AVATAR_SALT_FILE
  PGDATABASE=NAME zulip-db import-private-realm-s3 DESTINATION_SUBDOMAIN EXPORT_DIRECTORY UPLOADS_BUCKET AVATARS_BUCKET AVATAR_SALT_FILE
  PGDATABASE=NAME zulip-db clear-expired-sessions
  PGDATABASE=NAME zulip-db update-subscriber-counts [--since HOURS] [--realm SUBDOMAIN_OR_ID]
  PGDATABASE=NAME zulip-db process-search-batch
  PGDATABASE=NAME zulip-db upgrade [LOCAL_AVATARS_DIR]
  PGDATABASE=NAME zulip-db upgrade-s3 AVATAR_BUCKET

Set libpq connection parameters via PGHOST, PGPORT, PGUSER and other PG variables.
Initialize installs the staged PostgreSQL baseline in an empty database.
Initialize-server also creates the internal organization and system bots.
Restore into a separately provisioned database using a trusted PostgreSQL archive.
Upgrade applies zerver migrations 0457 through 0822 to an existing database.";

const EARLY_UPGRADE_SQL: &[u8] = include_bytes!("../../sql/upgrade_zerver_0803_to_0812.sql");
const DATA_UPGRADE_SQL: &[u8] = include_bytes!("../../sql/upgrade_zerver_0800_to_0803.sql");
const LEGACY_GROUP_AUDIT_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0456_to_0458.sql");
const LEGACY_GROUP_NAME_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0458_to_0459.sql");
const LEGACY_CODE_LANGUAGE_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0460_to_0461.sql");
const LEGACY_PLAYGROUND_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0461_to_0464.sql");
const LEGACY_NOTIFICATION_AUDIT_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0464_to_0468.sql");
const LEGACY_INVITATION_GROUP_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0468_to_0471.sql");
const LEGACY_MESSAGE_INDEX_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0471_to_0475.sql");
const LEGACY_TOPIC_PREFERENCES_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0475_to_0478.sql");
const LEGACY_HOME_VIEW_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0480_to_0483.sql");
const LEGACY_USER_MESSAGE_FLAGS_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0483_to_0486.sql");
const LEGACY_USER_ACCESS_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0486_to_0490.sql");
const LEGACY_ONBOARDING_STEP_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0490_to_0494.sql");
const LEGACY_SCHEDULED_READ_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0494_to_0497.sql");
const LEGACY_ANNOUNCEMENTS_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0497_to_0500.sql");
const LEGACY_MESSAGE_ACCESS_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0500_to_0502.sql");
const LEGACY_REALM_SETTINGS_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0502_to_0504.sql");
const LEGACY_PROFILE_DEFAULT_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0504_to_0508.sql");
const LEGACY_CHANNEL_CREATOR_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0509_to_0511.sql");
const LEGACY_NAMED_USER_GROUP_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0511_to_0515.sql");
const LEGACY_CONFIRMATION_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0515_to_0518.sql");
const LEGACY_INVITATION_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0518_to_0524.sql");
const LEGACY_PRESENCE_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0524_to_0530.sql");
const BIGINT_ID_UPGRADE_SQL: &[u8] = include_bytes!("../../sql/upgrade_zerver_0530_to_0531.sql");
const PUBLIC_CHANNEL_CREATION_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0531_to_0535.sql");
const PRIVATE_CHANNEL_CREATION_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0535_to_0540.sql");
const ONBOARDING_UPGRADE_SQL: &[u8] = include_bytes!("../../sql/upgrade_zerver_0540_to_0543.sql");
const EARLY_ATTACHMENT_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0543_to_0546.sql");
const EARLY_MESSAGE_POLICY_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0546_to_0552.sql");
const IMAGE_SETUP_UPGRADE_SQL: &[u8] = include_bytes!("../../sql/upgrade_zerver_0553_to_0558.sql");
const EARLY_REALM_PERMISSIONS_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0558_to_0569.sql");
const GROUP_MANAGEMENT_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0569_to_0577.sql");
const OWN_MESSAGE_DELETION_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0577_to_0582.sql");
const GROUP_HISTORY_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0582_to_0587.sql");
const REALM_GROUP_POLICY_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0587_to_0594.sql");
const REALM_EXPORT_HISTORY_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0594_to_0598.sql");
const GROUP_MEMBER_PERMISSION_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0598_to_0602.sql");
const CUSTOM_EMOJI_PERMISSION_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0602_to_0606.sql");
const LEAVE_GROUP_UPGRADE_SQL: &[u8] = include_bytes!("../../sql/upgrade_zerver_0606_to_0610.sql");
const LEGACY_CHANNEL_MOVEMENT_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0610_to_0616.sql");
const TOPIC_MOVE_PERMISSION_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0616_to_0621.sql");
const ORGANIZATION_INVITE_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0622_to_0628.sql");
const CHANNEL_EMAIL_AND_INVITE_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0628_to_0631.sql");
const GROUP_ADMINISTRATION_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0631_to_0640.sql");
const CHANNEL_POSTING_PERMISSION_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0640_to_0648.sql");
const BOT_AND_INVITE_PERMISSION_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0648_to_0659.sql");
const ARCHIVE_SETTINGS_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0659_to_0663.sql");
const WILDCARD_MENTION_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0663_to_0671.sql");
const ATTACHMENT_REALM_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0671_to_0679.sql");
const LEGACY_BILLING_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0679_to_0684.sql");
const TOPIC_RESOLUTION_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0684_to_0689.sql");
const MESSAGE_KIND_UPGRADE_SQL: &[u8] = include_bytes!("../../sql/upgrade_zerver_0689_to_0695.sql");
const EMPTY_TOPIC_UPGRADE_SQL: &[u8] = include_bytes!("../../sql/upgrade_zerver_0695_to_0697.sql");
const SCHEDULE_AND_ROLE_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0697_to_0701.sql");
const FOLDERS_AND_NAVIGATION_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0701_to_0709.sql");
const REALM_TOPICS_UPGRADE_SQL: &[u8] = include_bytes!("../../sql/upgrade_zerver_0709_to_0716.sql");
const TOPICS_UPGRADE_SQL: &[u8] = include_bytes!("../../sql/upgrade_zerver_0716_to_0718.sql");
const CHANNEL_MOVEMENT_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0718_to_0728.sql");
const LEGACY_ACCOUNT_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0728_to_0733.sql");
const DELETE_POLICY_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0733_to_0739.sql");
const LEGACY_PUSH_UPGRADE_SQL: &[u8] = include_bytes!("../../sql/upgrade_zerver_0739_to_0743.sql");
const REALM_CREATION_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0743_to_0747.sql");
const SCHEDULING_AND_FOLDER_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0747_to_0750.sql");
const CHANNEL_GROUP_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0750_to_0756.sql");
const EARLIEST_UPGRADE_SQL: &[u8] = include_bytes!("../../sql/upgrade_zerver_0756_to_0762.sql");
const CHANNEL_POLICY_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0762_to_0769.sql");
const MEDIA_METADATA_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0770_to_0772.sql");
const DEVICE_UPGRADE_SQL: &[u8] = include_bytes!("../../sql/upgrade_zerver_0772_to_0780.sql");
const LEGACY_REMOTE_DEVICE_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zilencer_0064_to_0067.sql");
const REMOTE_DEVICE_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zilencer_0067_to_0071.sql");
const REALM_SETTINGS_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0780_to_0788.sql");
const DIRECT_MESSAGE_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0788_to_0791.sql");
const EMOJI_UPGRADE_SQL: &[u8] = include_bytes!("../../sql/upgrade_zerver_0791_to_0792.sql");
const PUSH_AND_AUDIT_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0798_to_0800.sql");
const PERSONAL_RECIPIENT_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0797_to_0798.sql");
const RECIPIENT_SCHEMA_UPGRADE_SQL: &[u8] =
    include_bytes!("../../sql/upgrade_zerver_0792_to_0797.sql");
const DELETE_ORPHAN_RECIPIENTS_SQL: &[u8] =
    include_bytes!("../../sql/delete_orphan_recipients.sql");
const CONVERT_PERSONAL_RECIPIENTS_SQL: &[u8] =
    include_bytes!("../../sql/convert_personal_recipients.sql");
const DELETE_UNUSED_GROUPS_SQL: &[u8] =
    include_bytes!("../../sql/delete_unused_anonymous_groups.sql");
const UPGRADE_SQL: &[u8] = include_bytes!("../../sql/upgrade_zerver_0812_to_0822.sql");
const RECORD_SQUASHED_MIGRATIONS_SQL: &[u8] =
    include_bytes!("../../sql/record_applied_squashed_migrations.sql");
const CHECK_EMPTY_DATABASE_SQL: &[u8] = include_bytes!("../../sql/check_empty_database.sql");
const BOOTSTRAP_SQL: &[u8] = include_bytes!("../../sql/bootstrap_postgresql.sql");
const CLEAR_EXPIRED_SESSIONS_SQL: &[u8] = include_bytes!("../../sql/clear_expired_sessions.sql");
const PROCESS_SEARCH_BATCH_SQL: &[u8] = include_bytes!("../../sql/process_search_batch.sql");

fn database_name() -> Result<String> {
    let name = env::var("PGDATABASE").map_err(|_| "Set PGDATABASE to an explicit database name")?;
    if name.trim().is_empty()
        || name.contains('=')
        || name.starts_with("postgres://")
        || name.starts_with("postgresql://")
    {
        return Err("Set PGDATABASE to an explicit database name".into());
    }
    Ok(name)
}

fn check_status(program: &OsStr, status: ExitStatus) -> Result<()> {
    if !status.success() {
        return Err(format!("{} exited with {status}", program.display()).into());
    }
    Ok(())
}

fn output_parent(path: &Path) -> &Path {
    path.parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

fn dump_command(database: &str, format: &str) -> Command {
    let mut command = Command::new("pg_dump");
    command
        .arg("--no-password")
        .arg(format!("--format={format}"))
        .arg(format!("--dbname={database}"))
        .stdin(Stdio::null());
    command
}

fn backup(database: &str, archive: &Path) -> Result<()> {
    if archive.symlink_metadata().is_ok() {
        return Err(format!("Archive already exists: {}", archive.display()).into());
    }
    let temporary = NamedTempFile::new_in(output_parent(archive))?;
    let status = dump_command(database, "custom")
        .stdout(temporary.reopen()?)
        .status()?;
    check_status(OsStr::new("pg_dump"), status)?;
    temporary.as_file().sync_all()?;
    temporary.persist_noclobber(archive)?;
    Ok(())
}

fn restore(database: &str, archive: &Path, reset_permissions: bool) -> Result<()> {
    let mut command = Command::new("pg_restore");
    command
        .args(["--no-password", "--single-transaction", "--exit-on-error"])
        .arg(format!("--dbname={database}"));
    if reset_permissions {
        command.args(["--no-owner", "--no-privileges"]);
    }
    if archive.is_dir() {
        command
            .arg("--format=directory")
            .arg("--")
            .arg(archive.canonicalize()?)
            .stdin(Stdio::null());
    } else {
        command.arg("--format=custom").stdin(File::open(archive)?);
    }
    let status = command.status()?;
    check_status(command.get_program(), status)
}

fn psql_command(database: &str) -> Command {
    let mut command = Command::new("psql");
    command
        .args([
            "--no-password",
            "--no-psqlrc",
            "--set=ON_ERROR_STOP=1",
            "--file=-",
        ])
        .arg(format!("--dbname={database}"));
    command
}

fn sql_command(database: &str) -> Command {
    let mut command = psql_command(database);
    command.arg("--single-transaction");
    command
}

fn run_sql_file(database: &str, sql: File) -> std::io::Result<ExitStatus> {
    sql_command(database).stdin(sql).status()
}

fn reserve_realm_id(database: &str, reserved: &mut Option<i32>) -> Result<i32> {
    if let Some(id) = *reserved {
        return Ok(id);
    }
    let id = table_export::read_query(
        database.into(),
        b"SELECT nextval(pg_catalog.pg_get_serial_sequence('zulip.zerver_realm', 'id'));",
        &[],
        |reader| Ok(serde_json::from_reader(reader)?),
    )?;
    *reserved = Some(id);
    Ok(id)
}

fn run_sql(database: &str, scripts: &[&[u8]]) -> Result<()> {
    let mut child = sql_command(database).stdin(Stdio::piped()).spawn()?;
    let written = {
        let mut stdin = child.stdin.take().expect("psql has piped stdin");
        scripts
            .iter()
            .try_for_each(|script| stdin.write_all(script))
    };
    check_status(OsStr::new("psql"), child.wait()?)?;
    written?;
    Ok(())
}

fn write_copy_line(writer: &mut impl Write, name: &str, data: &str) -> Result<()> {
    fn escape(value: &str) -> String {
        value
            .replace('\\', "\\\\")
            .replace('\t', "\\t")
            .replace('\n', "\\n")
            .replace('\r', "\\r")
    }
    writeln!(writer, "{}\t{}", escape(name), escape(data))?;
    Ok(())
}

fn upgrade_database(location: upgrade_emoji::Location<'_>) -> Result<()> {
    let database = database_name()?;
    let link_validity_days: u32 = match env::var("ZULIP_NATIVE_REALM_CREATION_LINK_VALIDITY_DAYS") {
        Ok(days) => days.parse()?,
        Err(env::VarError::NotPresent) => 7,
        Err(error) => return Err(error.into()),
    };
    let redact_push = match env::var("ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT") {
        Ok(value) if matches!(value.as_str(), "" | "true" | "false") => value,
        Ok(_) => {
            return Err("ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT must be true or false".into());
        }
        Err(env::VarError::NotPresent) => String::new(),
        Err(error) => return Err(error.into()),
    };
    let legacy_settings = format!(
        "SET LOCAL zulip.realm_creation_link_validity_days = '{link_validity_days}';\n\
         SET LOCAL zulip.legacy_push_notification_redact_content = '{redact_push}';\n"
    );
    run_sql(
        &database,
        &[
            LEGACY_GROUP_AUDIT_UPGRADE_SQL,
            LEGACY_GROUP_NAME_UPGRADE_SQL,
        ],
    )?;
    upgrade_audit_metadata::migrate(&database)?;
    run_sql(
        &database,
        &[
            LEGACY_CODE_LANGUAGE_UPGRADE_SQL,
            LEGACY_PLAYGROUND_UPGRADE_SQL,
            LEGACY_NOTIFICATION_AUDIT_UPGRADE_SQL,
            LEGACY_INVITATION_GROUP_UPGRADE_SQL,
            LEGACY_MESSAGE_INDEX_UPGRADE_SQL,
            LEGACY_TOPIC_PREFERENCES_UPGRADE_SQL,
        ],
    )?;
    upgrade_realm_identity::migrate(&database)?;
    run_sql(
        &database,
        &[
            LEGACY_HOME_VIEW_UPGRADE_SQL,
            LEGACY_USER_MESSAGE_FLAGS_UPGRADE_SQL,
            LEGACY_USER_ACCESS_UPGRADE_SQL,
            LEGACY_ONBOARDING_STEP_UPGRADE_SQL,
            LEGACY_SCHEDULED_READ_UPGRADE_SQL,
            LEGACY_ANNOUNCEMENTS_UPGRADE_SQL,
            LEGACY_MESSAGE_ACCESS_UPGRADE_SQL,
            LEGACY_REALM_SETTINGS_UPGRADE_SQL,
            LEGACY_PROFILE_DEFAULT_UPGRADE_SQL,
        ],
    )?;
    upgrade_emoji_metadata::migrate(&database, &location)?;
    run_sql(
        &database,
        &[
            LEGACY_CHANNEL_CREATOR_UPGRADE_SQL,
            LEGACY_NAMED_USER_GROUP_UPGRADE_SQL,
            LEGACY_CONFIRMATION_UPGRADE_SQL,
            LEGACY_INVITATION_UPGRADE_SQL,
            LEGACY_PRESENCE_UPGRADE_SQL,
            BIGINT_ID_UPGRADE_SQL,
            PUBLIC_CHANNEL_CREATION_UPGRADE_SQL,
            PRIVATE_CHANNEL_CREATION_UPGRADE_SQL,
            ONBOARDING_UPGRADE_SQL,
        ],
    )?;
    upgrade_avatar_copy::migrate(&database, &location)?;
    run_sql(
        &database,
        &[
            EARLY_ATTACHMENT_UPGRADE_SQL,
            EARLY_MESSAGE_POLICY_UPGRADE_SQL,
        ],
    )?;
    upgrade_emoji_copy::migrate(&database, &location)?;
    let attachment_images = upgrade_attachment_images::prepare(&database)?;
    let emoji = upgrade_emoji::prepare(&database, location)?;
    run_sql(
        &database,
        &[
            legacy_settings.as_bytes(),
            IMAGE_SETUP_UPGRADE_SQL,
            EARLY_REALM_PERMISSIONS_UPGRADE_SQL,
            GROUP_MANAGEMENT_UPGRADE_SQL,
            &attachment_images,
            OWN_MESSAGE_DELETION_UPGRADE_SQL,
            GROUP_HISTORY_UPGRADE_SQL,
            REALM_GROUP_POLICY_UPGRADE_SQL,
            REALM_EXPORT_HISTORY_UPGRADE_SQL,
            GROUP_MEMBER_PERMISSION_UPGRADE_SQL,
            CUSTOM_EMOJI_PERMISSION_UPGRADE_SQL,
            LEAVE_GROUP_UPGRADE_SQL,
            LEGACY_CHANNEL_MOVEMENT_UPGRADE_SQL,
            TOPIC_MOVE_PERMISSION_UPGRADE_SQL,
            ORGANIZATION_INVITE_UPGRADE_SQL,
            CHANNEL_EMAIL_AND_INVITE_UPGRADE_SQL,
            GROUP_ADMINISTRATION_UPGRADE_SQL,
            CHANNEL_POSTING_PERMISSION_UPGRADE_SQL,
            BOT_AND_INVITE_PERMISSION_UPGRADE_SQL,
            ARCHIVE_SETTINGS_UPGRADE_SQL,
            WILDCARD_MENTION_UPGRADE_SQL,
            ATTACHMENT_REALM_UPGRADE_SQL,
            LEGACY_BILLING_UPGRADE_SQL,
            TOPIC_RESOLUTION_UPGRADE_SQL,
            MESSAGE_KIND_UPGRADE_SQL,
            EMPTY_TOPIC_UPGRADE_SQL,
            SCHEDULE_AND_ROLE_UPGRADE_SQL,
            FOLDERS_AND_NAVIGATION_UPGRADE_SQL,
            REALM_TOPICS_UPGRADE_SQL,
            TOPICS_UPGRADE_SQL,
            CHANNEL_MOVEMENT_UPGRADE_SQL,
            LEGACY_ACCOUNT_UPGRADE_SQL,
            DELETE_POLICY_UPGRADE_SQL,
            LEGACY_PUSH_UPGRADE_SQL,
            REALM_CREATION_UPGRADE_SQL,
            SCHEDULING_AND_FOLDER_UPGRADE_SQL,
            CHANNEL_GROUP_UPGRADE_SQL,
            EARLIEST_UPGRADE_SQL,
            CHANNEL_POLICY_UPGRADE_SQL,
            &emoji,
            MEDIA_METADATA_UPGRADE_SQL,
            CONVERT_PERSONAL_RECIPIENTS_SQL,
            DELETE_UNUSED_GROUPS_SQL,
            DEVICE_UPGRADE_SQL,
            LEGACY_REMOTE_DEVICE_UPGRADE_SQL,
            REMOTE_DEVICE_UPGRADE_SQL,
            REALM_SETTINGS_UPGRADE_SQL,
            DIRECT_MESSAGE_UPGRADE_SQL,
            EMOJI_UPGRADE_SQL,
            DELETE_ORPHAN_RECIPIENTS_SQL,
            RECIPIENT_SCHEMA_UPGRADE_SQL,
            PERSONAL_RECIPIENT_UPGRADE_SQL,
            PUSH_AND_AUDIT_UPGRADE_SQL,
            DATA_UPGRADE_SQL,
            EARLY_UPGRADE_SQL,
            UPGRADE_SQL,
            RECORD_SQUASHED_MIGRATIONS_SQL,
        ],
    )
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match args.as_slice() {
        [action] if action == "initialize" => run_sql(
            &database_name()?,
            &[CHECK_EMPTY_DATABASE_SQL, BOOTSTRAP_SQL],
        ),
        [action] if action == "initialize-server" => initialize::server(&database_name()?),
        [action, options @ ..] if action == "update-subscriber-counts" => {
            subscriber_counts::reconcile(&database_name()?, options)
        }
        [action] if action == "clear-expired-sessions" => {
            run_sql(&database_name()?, &[CLEAR_EXPIRED_SESSIONS_SQL])
        }
        [action, host, realm_name, email, owner_name, password_file]
            if action == "create-first-realm" =>
        {
            first_realm::create(
                &database_name()?,
                host.to_str().ok_or("Expected a UTF-8 hostname")?,
                realm_name
                    .to_str()
                    .ok_or("Expected a UTF-8 organization name")?,
                email.to_str().ok_or("Expected a UTF-8 email address")?,
                owner_name.to_str().ok_or("Expected a UTF-8 owner name")?,
                Path::new(password_file),
            )
        }
        [action, subdomain, email, password_file] if action == "set-user-password" => {
            password::set(
                &database_name()?,
                subdomain
                    .to_str()
                    .ok_or("Expected a UTF-8 realm subdomain")?,
                email.to_str().ok_or("Expected a UTF-8 email address")?,
                Path::new(password_file),
            )
        }
        [
            action,
            origin,
            subdomain,
            client_name,
            name_formatted,
            options @ ..,
            token,
        ] if action == "export-scim-reads-policy" => {
            let mut capabilities = scim::Capabilities::default();
            for option in options {
                match option.to_str() {
                    Some("--user-creation") => capabilities.user_creation = true,
                    Some("--user-lifecycle") => capabilities.user_lifecycle = true,
                    Some("--group-writes") => capabilities.group_writes = true,
                    Some("--user-name-notifications") => {
                        capabilities.user_name_notifications = true
                    }
                    Some("--user-role-changes") => capabilities.user_role_changes = true,
                    Some("--user-email-changes") => capabilities.user_email_changes = true,
                    Some(option) if capabilities.custom_profile_fields.is_none() => {
                        let mapping = option
                            .strip_prefix("--custom-profile-fields=")
                            .ok_or(USAGE)?;
                        capabilities.custom_profile_fields = Some(serde_json::from_str(mapping)?);
                    }
                    _ => return Err(USAGE.into()),
                }
            }
            scim::export_read_policy(
                &database_name()?,
                origin.to_str().ok_or("Expected a UTF-8 HTTPS origin")?,
                subdomain
                    .to_str()
                    .ok_or("Expected a UTF-8 realm subdomain")?,
                client_name
                    .to_str()
                    .ok_or("Expected a UTF-8 SCIM client name")?,
                name_formatted
                    .to_str()
                    .ok_or("Expected true or false")?
                    .parse()?,
                capabilities,
                Path::new(token),
            )
        }
        [action, archive] if action == "backup" => backup(&database_name()?, Path::new(archive)),
        [action] if action == "backup-stdout" => {
            let mut command = dump_command(&database_name()?, "custom");
            let status = command.status()?;
            check_status(command.get_program(), status)
        }
        [action, archive] if action == "restore" => {
            restore(&database_name()?, Path::new(archive), false)
        }
        [action, archive] if action == "restore-empty" => {
            let database = database_name()?;
            run_sql(&database, &[CHECK_EMPTY_DATABASE_SQL])?;
            restore(&database, Path::new(archive), true)
        }
        [action, archive, settings, uploads] if action == "backup-site" => site::backup(
            &database_name()?,
            Path::new(archive),
            Path::new(settings),
            Path::new(uploads),
        ),
        [action, archive, directory]
            if action == "unpack-site" || action == "unpack-local-site" =>
        {
            site::unpack(
                Path::new(archive),
                Path::new(directory),
                action == "unpack-local-site",
            )
        }
        [action, input, directory] if action == "unpack-slack-export" => {
            slack_archive::unpack(Path::new(input), Path::new(directory))
        }
        [action] if action == "render-slack-attachments" || action == "render-slack-blocks" => {
            let source = std::io::read_to_string(std::io::stdin().lock())?;
            let pieces = if action == "render-slack-attachments" {
                _zulip_backend::slack_markup::prepare_attachments(&source)
            } else {
                _zulip_backend::slack_markup::prepare_blocks(&source)
            }
            .ok_or("Unsupported Slack message content")?;
            println!("{}", serde_json::to_string(&pieces)?);
            Ok(())
        }
        [action] if action == "convert-slack-text" => {
            let mut output = io::BufWriter::new(io::stdout().lock());
            for line in io::stdin().lock().lines() {
                let display: _zulip_backend::slack_markup::DisplayRequest =
                    serde_json::from_str(&line?)?;
                serde_json::to_writer(&mut output, &display.convert())?;
                output.write_all(b"\n")?;
            }
            output.flush()?;
            Ok(())
        }
        [action] if action == "plan-slack-profile-fields" => slack_profile_fields::plan(),
        [action] if action == "select-slack-emojis" => slack_media::select_emojis(),
        [action, directory] if action == "check-slack-uploads" => {
            slack_media::present_uploads(Path::new(directory))
        }
        [action] if action == "plan-slack-profiles" => slack_profiles::plan(),
        [action, directory] if action == "summarize-slack-threads" => {
            slack_threads::summarize(Path::new(directory))
        }
        [action, directory] if action == "classify-slack-activity" => {
            slack_activity::classify(Path::new(directory))
        }
        [action, directory] if action == "plan-slack-conversations" => {
            slack_conversations::plan(Path::new(directory))
        }
        [action, directory, day] if action == "read-slack-export-day" => slack_messages::read_day(
            Path::new(directory),
            day.to_str().ok_or("Expected a UTF-8 filename")?,
        ),
        [action, directory, archive] if action == "pack-realm" => {
            realm::pack(Path::new(directory), Path::new(archive))
        }
        [action, archive, directory] if action == "unpack-realm" => {
            realm::unpack(Path::new(archive), Path::new(directory))
        }
        [action, subdomain, files, avatars, salt, archive]
            if matches!(
                action.to_str(),
                Some(
                    "export-public-realm"
                        | "export-consented-realm"
                        | "export-full-realm"
                        | "export-public-realm-s3"
                        | "export-consented-realm-s3"
                        | "export-full-realm-s3"
                )
            ) =>
        {
            let action = action.to_str().expect("matched export command");
            let (uploads, media) = if !action.ends_with("-s3") {
                (
                    attachments::Location::Local(Path::new(files)),
                    realm_media::Location::Local(Path::new(avatars)),
                )
            } else {
                (
                    attachments::Location::S3(
                        files
                            .to_str()
                            .ok_or("Expected a UTF-8 uploads bucket name")?,
                    ),
                    realm_media::Location::S3(
                        avatars
                            .to_str()
                            .ok_or("Expected a UTF-8 avatars bucket name")?,
                    ),
                )
            };
            let scope = match action {
                "export-consented-realm" | "export-consented-realm-s3" => {
                    export_snapshot::Scope::Consent
                }
                "export-full-realm" | "export-full-realm-s3" => export_snapshot::Scope::Full,
                _ => export_snapshot::Scope::Public,
            };
            public_realm::export(
                &database_name()?,
                subdomain
                    .to_str()
                    .ok_or("Expected a UTF-8 realm subdomain")?,
                scope,
                uploads,
                media,
                Path::new(salt),
                Path::new(archive),
            )
        }
        [action, subdomain, directory] if action == "export-public-messages" => messages::export(
            database_name()?.as_str().into(),
            subdomain
                .to_str()
                .ok_or("Expected a UTF-8 realm subdomain")?,
            None,
            Path::new(directory),
        ),
        [action, subdomain, directory]
            if action == "export-consented-messages" || action == "export-full-messages" =>
        {
            messages::export_scoped(
                database_name()?.as_str().into(),
                subdomain
                    .to_str()
                    .ok_or("Expected a UTF-8 realm subdomain")?,
                if action == "export-consented-messages" {
                    export_snapshot::Scope::Consent
                } else {
                    export_snapshot::Scope::Full
                },
                None,
                Path::new(directory),
            )
        }
        [action, subdomain, files, directory]
            if matches!(
                action.to_str(),
                Some("export-public-content" | "export-consented-content" | "export-full-content")
            ) =>
        {
            let scope = match action.to_str() {
                Some("export-consented-content") => export_snapshot::Scope::Consent,
                Some("export-full-content") => export_snapshot::Scope::Full,
                _ => export_snapshot::Scope::Public,
            };
            messages::export_scoped(
                database_name()?.as_str().into(),
                subdomain
                    .to_str()
                    .ok_or("Expected a UTF-8 realm subdomain")?,
                scope,
                Some(attachments::Location::Local(Path::new(files))),
                Path::new(directory),
            )
        }
        [action, subdomain, bucket, directory] if action == "export-public-content-s3" => {
            messages::export(
                database_name()?.as_str().into(),
                subdomain
                    .to_str()
                    .ok_or("Expected a UTF-8 realm subdomain")?,
                Some(attachments::Location::S3(
                    bucket
                        .to_str()
                        .ok_or("Expected a UTF-8 uploads bucket name")?,
                )),
                Path::new(directory),
            )
        }
        [action, subdomain, output] if action == "export-public-accounts" => {
            realm_accounts::export(
                database_name()?.as_str().into(),
                subdomain
                    .to_str()
                    .ok_or("Expected a UTF-8 realm subdomain")?,
                Path::new(output),
            )
        }
        [action, subdomain, output]
            if action == "export-consented-accounts" || action == "export-full-accounts" =>
        {
            realm_accounts::export_scoped(
                database_name()?.as_str().into(),
                subdomain
                    .to_str()
                    .ok_or("Expected a UTF-8 realm subdomain")?,
                if action == "export-consented-accounts" {
                    export_snapshot::Scope::Consent
                } else {
                    export_snapshot::Scope::Full
                },
                Path::new(output),
            )
        }
        [action, subdomain, output] if action == "export-realm-analytics" => analytics::export(
            database_name()?.as_str().into(),
            subdomain
                .to_str()
                .ok_or("Expected a UTF-8 realm subdomain")?,
            Path::new(output),
        ),
        [action, subdomain, output, option] if action == "export-realm-settings" => {
            let scope = match option.to_str() {
                Some("--scope=consent") => export_snapshot::Scope::Consent,
                Some("--scope=full") => export_snapshot::Scope::Full,
                _ => return Err("Expected --scope=consent or --scope=full".into()),
            };
            realm_settings::export_scoped(
                database_name()?.as_str().into(),
                subdomain
                    .to_str()
                    .ok_or("Expected a UTF-8 realm subdomain")?,
                scope,
                Path::new(output),
            )
        }
        [action, subdomain, output] if action == "export-realm-settings" => realm_settings::export(
            database_name()?.as_str().into(),
            subdomain
                .to_str()
                .ok_or("Expected a UTF-8 realm subdomain")?,
            Path::new(output),
        ),
        [action, subdomain, source, salt, directory] if action == "export-realm-media" => {
            realm_media::export(
                database_name()?.as_str().into(),
                subdomain
                    .to_str()
                    .ok_or("Expected a UTF-8 realm subdomain")?,
                Path::new(source),
                Path::new(salt),
                Path::new(directory),
            )
        }
        [action] if action == "export-realm-migration-status" => {
            realm::export_migration_status(&database_name()?)
        }
        [action, directory] if action == "check-realm-import" => realm::check_import(
            Path::new(directory),
            realm::local_status(&database_name()?)?,
        ),
        [action, subdomain, directory, options @ ..]
            if (action == "import-public-realm" || action == "import-private-realm")
                && matches!(options.len(), 0 | 1 | 3) =>
        {
            realm_import::import(
                &database_name()?,
                subdomain
                    .to_str()
                    .ok_or("Expected a UTF-8 realm subdomain")?,
                Path::new(directory),
                action == "import-private-realm",
                realm_import::Location::Local {
                    files: options.first().map(Path::new),
                    avatars: match options {
                        [_, avatars, salt] => Some((Path::new(avatars), Path::new(salt))),
                        _ => None,
                    },
                },
            )
        }
        [action, subdomain, directory, uploads, avatars, salt]
            if action == "import-public-realm-s3" || action == "import-private-realm-s3" =>
        {
            realm_import::import(
                &database_name()?,
                subdomain
                    .to_str()
                    .ok_or("Expected a UTF-8 realm subdomain")?,
                Path::new(directory),
                action == "import-private-realm-s3",
                realm_import::Location::S3 {
                    uploads: uploads
                        .to_str()
                        .ok_or("Expected a UTF-8 uploads bucket name")?,
                    avatars: avatars
                        .to_str()
                        .ok_or("Expected a UTF-8 avatars bucket name")?,
                    salt: Path::new(salt),
                },
            )
        }
        [action, directory, server_status] if action == "check-realm-import" => {
            realm::check_import(
                Path::new(directory),
                realm::read_status(Path::new(server_status))?,
            )
        }
        [action] if action == "process-search-batch" => {
            run_sql(&database_name()?, &[PROCESS_SEARCH_BATCH_SQL])
        }
        [action, options @ ..] if action == "upgrade" && options.len() <= 1 => upgrade_database(
            upgrade_emoji::Location::Local(options.first().map(Path::new)),
        ),
        [action, bucket] if action == "upgrade-s3" => {
            let bucket = bucket
                .to_str()
                .ok_or("Expected a UTF-8 avatar bucket name")?;
            upgrade_database(upgrade_emoji::Location::S3(bucket))
        }
        [action] if action == "--help" || action == "-h" => {
            println!("{USAGE}");
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
}
