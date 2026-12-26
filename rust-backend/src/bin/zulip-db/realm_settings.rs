use std::path::Path;

use super::{Result, table_export::export_table_file};

const EXPORT_SQL: &[u8] = include_bytes!("../../../sql/export_realm_settings.sql");
const FIELD_MAP: &str = include_str!("../../../sql/export_realm_settings_fields.json");
const TABLES: &[&str] = &[
    "zerver_channelfolder",
    "zerver_customprofilefield",
    "zerver_defaultstream",
    "zerver_groupgroupmembership",
    "zerver_namedusergroup",
    "zerver_presencesequence",
    "zerver_realm",
    "zerver_realmauthenticationmethod",
    "zerver_realmdomain",
    "zerver_realmemoji",
    "zerver_realmfilter",
    "zerver_realmplayground",
    "zerver_realmuserdefault",
    "zerver_recipient",
    "zerver_stream",
    "zerver_usergroup",
    "zerver_usergroupmembership",
];

pub(super) fn export(database: &str, subdomain: &str, destination: &Path) -> Result<()> {
    export_table_file(
        database,
        subdomain,
        destination,
        EXPORT_SQL,
        &[format!("--set=settings_fields={FIELD_MAP}")],
        TABLES,
    )
}
