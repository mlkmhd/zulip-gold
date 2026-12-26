use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};

use super::Result;

#[derive(Clone, Copy)]
pub(super) enum Scope {
    Public,
    Consent,
    Full,
}

impl Scope {
    pub(super) fn setting(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Consent => "consent",
            Self::Full => "full",
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct ExportDatabase<'a> {
    pub(super) name: &'a str,
    snapshot: Option<&'a str>,
}

impl<'a> From<&'a str> for ExportDatabase<'a> {
    fn from(name: &'a str) -> Self {
        Self {
            name,
            snapshot: None,
        }
    }
}

impl ExportDatabase<'_> {
    pub(super) fn write_begin(self, mut sql: impl Write) -> Result<()> {
        if let Some(snapshot) = self.snapshot {
            writeln!(sql, "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY;")?;
            writeln!(sql, "SET TRANSACTION SNAPSHOT '{snapshot}';")?;
        }
        Ok(())
    }
}

pub(super) struct Snapshot<'a> {
    name: &'a str,
    id: String,
    child: Child,
    input: Option<ChildStdin>,
}

impl<'a> Snapshot<'a> {
    pub(super) fn new(name: &'a str) -> Result<Self> {
        let mut child = Command::new("psql")
            .args(["-XqAtw", "--set=ON_ERROR_STOP=1"])
            .arg(format!("--dbname={name}"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let input = child.stdin.take().expect("psql stdin is piped");
        let output = child.stdout.take().expect("psql stdout is piped");
        let mut snapshot = Self {
            name,
            id: String::new(),
            child,
            input: Some(input),
        };
        let input = snapshot.input.as_mut().expect("snapshot session is open");
        writeln!(
            input,
            "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY; SELECT pg_export_snapshot();"
        )?;
        let mut line = String::new();
        BufReader::new(output).read_line(&mut line)?;
        let id = line.trim_end();
        if id.is_empty()
            || !id
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
        {
            return Err("PostgreSQL did not return a valid export snapshot".into());
        }
        snapshot.id = id.to_owned();
        Ok(snapshot)
    }

    pub(super) fn database(&self) -> ExportDatabase<'_> {
        ExportDatabase {
            name: self.name,
            snapshot: Some(&self.id),
        }
    }
}

impl Drop for Snapshot<'_> {
    fn drop(&mut self) {
        // EOF closes the interactive session and releases the snapshot.
        drop(self.input.take());
        let _ = self.child.wait();
    }
}
