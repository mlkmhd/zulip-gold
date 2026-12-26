use std::path::Path;

use super::{Result, export_snapshot::ExportDatabase, table_export::export_table_file};

const EXPORT_SQL: &[u8] = include_bytes!("../../../sql/export_realm_analytics.sql");
const TABLES: &[&str] = &[
    "analytics_realmcount",
    "analytics_streamcount",
    "analytics_usercount",
];

pub(super) fn export(
    database: ExportDatabase<'_>,
    subdomain: &str,
    destination: &Path,
) -> Result<()> {
    export_table_file(database, subdomain, destination, EXPORT_SQL, &[], TABLES)
}
