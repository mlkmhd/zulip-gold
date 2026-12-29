use std::{
    io::{self, BufWriter, Write},
    path::Path,
};

use serde::Serialize;
use url::Url;

use super::{Result, local_files};

pub(super) fn select_emojis() -> Result<()> {
    let entries: Vec<(String, String)> = serde_json::from_reader(io::stdin().lock())?;
    let mut selected = Vec::new();
    for (name, source) in entries {
        if source.starts_with("alias:") && !source.contains("://") {
            continue;
        }
        if source
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control() || ch == '\\')
        {
            return Err("Unsupported Slack emoji URL syntax".into());
        }
        let (_, remainder) = source
            .split_once("://")
            .ok_or("Missing Slack emoji URL scheme")?;
        let authority = remainder.split(['/', '?', '#']).next().unwrap_or_default();
        let raw_host = authority.split(':').next().unwrap_or_default();
        let parsed = Url::parse(&source)?;
        if parsed
            .host_str()
            .is_none_or(|host| !host.eq_ignore_ascii_case(raw_host))
            || !parsed.username().is_empty()
            || parsed.password().is_some()
        {
            return Err("Unsupported Slack emoji URL authority".into());
        }
        if raw_host.eq_ignore_ascii_case("emoji.slack-edge.com") {
            selected.push((name, source));
        }
    }
    write_json(&selected)
}

pub(super) fn present_uploads(directory: &Path) -> Result<()> {
    let uploads = local_files::open_root(directory)?;
    let paths: Vec<String> = serde_json::from_reader(io::stdin().lock())?;
    let mut present = Vec::new();
    for path in paths {
        if local_files::open_optional(&uploads, &path)?.is_some() {
            present.push(path);
        }
    }
    write_json(&present)
}

fn write_json(value: &impl Serialize) -> Result<()> {
    let mut output = BufWriter::new(io::stdout().lock());
    serde_json::to_writer(&mut output, value)?;
    writeln!(output)?;
    output.flush()?;
    Ok(())
}
