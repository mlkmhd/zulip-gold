use std::io::{BufRead, BufReader, BufWriter, Seek, Write};
use std::path::Path;
use std::process::{ChildStdout, Command, Stdio};

use tempfile::NamedTempFile;

use super::{Result, check_status, export_snapshot::ExportDatabase, output_parent};

pub(super) fn export_table_file(
    database: ExportDatabase<'_>,
    subdomain: &str,
    destination: &Path,
    sql: &[u8],
    settings: &[String],
    names: &'static [&'static str],
) -> Result<()> {
    if destination.symlink_metadata().is_ok() {
        return Err(format!("Destination already exists: {}", destination.display()).into());
    }
    let mut temporary = NamedTempFile::new_in(output_parent(destination))?;
    read_realm_query(database, subdomain, sql, settings, |reader| {
        let mut tables = TableArrays::new(BufWriter::new(temporary.as_file_mut()), names)?;
        for line in reader.lines() {
            let line = line?;
            let (kind, json) = line
                .strip_prefix('\t')
                .and_then(|row| row.split_once('\t'))
                .ok_or("Invalid table result from PostgreSQL")?;
            if json.is_empty() {
                return Err(format!("Missing fields in PostgreSQL export of {kind}").into());
            }
            tables.write(kind, json)?;
        }
        tables.finish()?;
        Ok(())
    })?;
    temporary.as_file().sync_all()?;
    temporary.persist_noclobber(destination)?;
    Ok(())
}

pub(super) fn read_realm_query<T>(
    database: ExportDatabase<'_>,
    subdomain: &str,
    sql: &[u8],
    settings: &[String],
    read: impl FnOnce(BufReader<ChildStdout>) -> Result<T>,
) -> Result<T> {
    let mut args = vec![format!("--set=realm={subdomain}")];
    args.extend_from_slice(settings);
    read_query(database, sql, &args, |mut reader| {
        read_realm_header(&mut reader, subdomain)?;
        read(reader)
    })
}

pub(super) fn read_query<T>(
    database: ExportDatabase<'_>,
    sql: &[u8],
    settings: &[String],
    read: impl FnOnce(BufReader<ChildStdout>) -> Result<T>,
) -> Result<T> {
    let mut query = tempfile::tempfile()?;
    database.write_begin(&mut query)?;
    query.write_all(sql)?;
    query.rewind()?;

    let mut command = Command::new("psql");
    let mut child = command
        .args([
            "--no-password",
            "--no-psqlrc",
            "--quiet",
            "--no-align",
            "--tuples-only",
            "--field-separator=\t",
            "--set=ON_ERROR_STOP=1",
            "--set=FETCH_COUNT=1000",
            "--file=-",
        ])
        .arg(format!("--dbname={}", database.name))
        .args(settings)
        .env("PGCLIENTENCODING", "UTF8")
        .stdin(query)
        .stdout(Stdio::piped())
        .spawn()?;
    let output = child.stdout.take().expect("psql stdout is piped");
    let result = read(BufReader::new(output));
    if result.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    let result = result?;
    check_status(command.get_program(), status)?;
    Ok(result)
}

fn read_realm_header(reader: &mut impl BufRead, subdomain: &str) -> Result<()> {
    let header = reader
        .lines()
        .next()
        .transpose()?
        .ok_or("Missing realm result from PostgreSQL")?;
    let id = header
        .strip_prefix("0\trealm\t")
        .ok_or("Invalid realm result from PostgreSQL")?;
    if id.is_empty() {
        return Err(format!("No realm with subdomain {subdomain:?}").into());
    }
    id.parse::<i64>()?;
    Ok(())
}

// PostgreSQL orders the records by table name and row ID. Fill in empty tables
// so the resulting JSON object always has all of the declared arrays.
pub(super) struct TableArrays<W> {
    tables: &'static [&'static str],
    file: W,
    table: usize,
    has_record: bool,
}

impl<W: Write> TableArrays<W> {
    pub(super) fn new(mut file: W, tables: &'static [&'static str]) -> Result<Self> {
        write!(file, "{{\"{}\":[", tables[0])?;
        Ok(Self {
            tables,
            file,
            table: 0,
            has_record: false,
        })
    }

    pub(super) fn write(&mut self, kind: &str, json: &str) -> Result<()> {
        let table = self
            .tables
            .iter()
            .position(|name| *name == kind)
            .ok_or("Unexpected table in PostgreSQL export")?;
        if table < self.table {
            return Err("Out-of-order tables in PostgreSQL export".into());
        }
        self.advance(table)?;
        if self.has_record {
            self.file.write_all(b",")?;
        }
        self.file.write_all(json.as_bytes())?;
        self.has_record = true;
        Ok(())
    }

    fn advance(&mut self, table: usize) -> Result<()> {
        while self.table < table {
            self.table += 1;
            write!(self.file, "],\"{}\":[", self.tables[self.table])?;
            self.has_record = false;
        }
        Ok(())
    }

    pub(super) fn finish(mut self) -> Result<W> {
        self.advance(self.tables.len() - 1)?;
        self.file.write_all(b"]}\n")?;
        self.file.flush()?;
        Ok(self.file)
    }
}
