use std::{env, path::Path};

use super::{Result, export_snapshot::ExportDatabase, table_export::export_table_file};

const EXPORT_SQL: &[u8] = concat!(
    include_str!("../../../sql/export_public_accounts.sql"),
    include_str!("../../../sql/export_table_projection.sql"),
)
.as_bytes();
const FIELD_MAP: &str = include_str!("../../../sql/export_public_accounts_fields.json");
const TABLES: &[&str] = &[
    "zerver_customprofilefieldvalue",
    "zerver_subscription",
    "zerver_userprofile",
    "zerver_userprofile_crossrealm",
    "zerver_userprofile_mirrordummy",
];

pub(super) fn export(
    database: ExportDatabase<'_>,
    subdomain: &str,
    destination: &Path,
) -> Result<()> {
    let system_realm =
        env::var("ZULIP_SYSTEM_BOT_REALM").unwrap_or_else(|_| "zulipinternal".into());
    export_table_file(
        database,
        subdomain,
        destination,
        EXPORT_SQL,
        &[
            format!("--set=system_bot_realm={system_realm}"),
            format!("--set=account_fields={FIELD_MAP}"),
        ],
        TABLES,
    )
}
