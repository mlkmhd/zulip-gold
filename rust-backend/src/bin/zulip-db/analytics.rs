use std::io::{BufRead, BufWriter};
use std::path::Path;

use tempfile::NamedTempFile;

use super::{
    Result, output_parent,
    table_export::{TableArrays, read_realm_query},
};

const EXPORT_SQL: &[u8] = include_bytes!("../../../sql/export_realm_analytics.sql");
const TABLES: &[&str] = &[
    "analytics_realmcount",
    "analytics_streamcount",
    "analytics_usercount",
];

pub(super) fn export(database: &str, subdomain: &str, destination: &Path) -> Result<()> {
    if destination.symlink_metadata().is_ok() {
        return Err(format!("Destination already exists: {}", destination.display()).into());
    }
    let mut temporary = NamedTempFile::new_in(output_parent(destination))?;
    read_realm_query(database, subdomain, EXPORT_SQL, &[], |reader| {
        let mut tables = TableArrays::new(BufWriter::new(temporary.as_file_mut()), TABLES)?;
        for line in reader.lines() {
            let line = line?;
            let (kind, json) = line
                .strip_prefix('\t')
                .and_then(|row| row.split_once('\t'))
                .ok_or("Invalid analytics result from PostgreSQL")?;
            tables.write(kind, json)?;
        }
        tables.finish()?;
        Ok(())
    })?;
    temporary.as_file().sync_all()?;
    temporary.persist_noclobber(destination)?;
    Ok(())
}
