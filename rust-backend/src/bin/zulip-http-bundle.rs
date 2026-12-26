use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::error::Error;
use std::fs::{self, File, Permissions};
use std::io::{self, Read, Seek, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use flate2::{Compression, read::MultiGzDecoder, write::GzEncoder};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tar::{Archive, Builder, EntryType, Header};
use tempfile::NamedTempFile;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const BINARY: &str = "bin/zulip-http";
const MANIFEST: &str = "manifest.json";
const PLATFORM: &str = "ubuntu-24.04-x86_64";
const PURPOSE: &str = "staged read pilots; not an installation or route activation";
const CONFIGS: &str = include_str!("../../tools/standalone_read_configs.txt");
const MAX_MANIFEST_SIZE: u64 = 8192;
const USAGE: &str = "Usage:
  zulip-http-bundle build REPO OUTPUT
  zulip-http-bundle verify ARCHIVE COMMIT SHA256
  zulip-http-bundle install ARCHIVE COMMIT SHA256 BINARY_PATH";

#[derive(Deserialize, Serialize)]
struct Manifest {
    build_id: String,
    platform: String,
    cargo_features: Vec<String>,
    purpose: String,
    files: BTreeMap<String, String>,
}

struct DigestReader<R> {
    input: R,
    digest: Sha256,
}

impl<R: Read> DigestReader<R> {
    fn new(input: R) -> Self {
        Self {
            input,
            digest: Sha256::new(),
        }
    }

    fn finish(self) -> String {
        use std::fmt::Write as _;

        let mut hex = String::with_capacity(64);
        for byte in self.digest.finalize() {
            write!(hex, "{byte:02x}").expect("writing to a String cannot fail");
        }
        hex
    }
}

impl<R: Read> Read for DigestReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let size = self.input.read(buffer)?;
        self.digest.update(&buffer[..size]);
        Ok(size)
    }
}

fn member_paths() -> impl Iterator<Item = String> {
    std::iter::once(BINARY.to_owned())
        .chain(CONFIGS.lines().map(|name| format!("staging/nginx/{name}")))
}

fn mode(path: &str) -> u32 {
    if path == BINARY { 0o755 } else { 0o644 }
}

fn temporary_output(output: &Path) -> io::Result<NamedTempFile> {
    let parent = output.parent().filter(|path| !path.as_os_str().is_empty());
    NamedTempFile::new_in(parent.unwrap_or_else(|| Path::new(".")))
}

fn git(repo: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(String::from_utf8(output.stdout)?
        .trim_end_matches('\n')
        .to_owned())
}

fn exact_checkout(repo: &Path) -> Result<String> {
    if Path::new(&git(repo, &["rev-parse", "--show-toplevel"])?) != repo {
        return Err("The source must be the root of a Zulip Git checkout".into());
    }
    if !git(repo, &["status", "--porcelain", "--untracked-files=all"])?.is_empty() {
        return Err("Build from a clean Git checkout".into());
    }
    git(repo, &["rev-parse", "HEAD"])
}

fn build_binary(repo: &Path) -> Result<PathBuf> {
    let manifest = repo.join("rust-backend/Cargo.toml");
    let output = Command::new("cargo")
        .current_dir(repo)
        .env("RUSTUP_AUTO_INSTALL", "0")
        .args([
            "build",
            "--locked",
            "--offline",
            "--release",
            "--no-default-features",
        ])
        .args([
            "--features",
            "http",
            "--bin",
            "zulip-http",
            "--message-format=json-render-diagnostics",
        ])
        .arg("--manifest-path")
        .arg(&manifest)
        .stderr(Stdio::inherit())
        .output()?;
    let mut binaries = Vec::new();
    for line in output
        .stdout
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
    {
        let event: serde_json::Value = serde_json::from_slice(line)?;
        if event["reason"] == "compiler-message"
            && let Some(message) = event["message"]["rendered"].as_str()
        {
            io::stderr().write_all(message.as_bytes())?;
        }
        if event["reason"] == "compiler-artifact"
            && event["target"]["name"] == "zulip-http"
            && event["manifest_path"].as_str().map(Path::new) == Some(manifest.as_path())
            && let Some(executable) = event["executable"].as_str()
        {
            binaries.push(PathBuf::from(executable));
        }
    }
    if !output.status.success() {
        return Err(format!("Cargo build failed with {}", output.status).into());
    }
    match binaries.as_slice() {
        [binary] if binary.is_file() => Ok(binary.clone()),
        _ => Err("Cargo did not produce the expected zulip-http executable".into()),
    }
}

fn write_bundle(repo: &Path, commit: String, binary: &Path, output: &Path) -> Result<String> {
    let mut temporary = temporary_output(output)?;
    let encoder = GzEncoder::new(temporary.as_file_mut(), Compression::default());
    let mut archive = Builder::new(encoder);
    let mut manifest = Manifest {
        build_id: commit,
        platform: PLATFORM.to_owned(),
        cargo_features: vec!["http".to_owned()],
        purpose: PURPOSE.to_owned(),
        files: BTreeMap::new(),
    };
    for name in member_paths() {
        let path = if name == BINARY {
            binary.to_path_buf()
        } else {
            repo.join("rust-backend").join(&name)
        };
        let file = File::open(path)?;
        let mut header = Header::new_ustar();
        header.set_size(file.metadata()?.len());
        header.set_mode(mode(&name));
        header.set_entry_type(EntryType::Regular);
        let mut reader = DigestReader::new(file);
        archive.append_data(&mut header, &name, &mut reader)?;
        manifest.files.insert(name, reader.finish());
    }
    let encoded = serde_json::to_vec_pretty(&manifest)?;
    let mut header = Header::new_ustar();
    header.set_size(encoded.len() as u64);
    header.set_mode(mode(MANIFEST));
    header.set_entry_type(EntryType::Regular);
    archive.append_data(&mut header, MANIFEST, encoded.as_slice())?;
    archive.into_inner()?.finish()?;
    temporary.as_file_mut().rewind()?;
    let mut reader = DigestReader::new(temporary.as_file_mut());
    io::copy(&mut reader, &mut io::sink())?;
    let digest = reader.finish();
    temporary.as_file().sync_all()?;
    temporary.persist_noclobber(output)?;
    Ok(digest)
}

fn check_hex(value: &str, len: usize, label: &str) -> Result<()> {
    if value.len() != len
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(format!("Expected a full lowercase {label}").into());
    }
    Ok(())
}

fn verify(
    archive: &Path,
    commit: &str,
    expected_digest: &str,
    mut binary: Option<&mut File>,
) -> Result<()> {
    check_hex(commit, 40, "Git commit ID")?;
    check_hex(expected_digest, 64, "SHA-256 digest")?;
    let mut archive_file = File::open(archive)?;
    let mut reader = DigestReader::new(&mut archive_file);
    io::copy(&mut reader, &mut io::sink())?;
    if reader.finish() != expected_digest {
        return Err("Bundle SHA-256 mismatch".into());
    }
    archive_file.rewind()?;

    let mut expected = member_paths()
        .chain([MANIFEST.to_owned()])
        .collect::<BTreeSet<_>>();
    let mut files = BTreeMap::new();
    let mut manifest = None;
    let input = DigestReader::new(archive_file);
    let mut archive = Archive::new(MultiGzDecoder::new(input));
    for entry in archive.entries()? {
        let entry = entry?;
        let name = std::str::from_utf8(&entry.path_bytes())?.to_owned();
        if !expected.remove(&name) {
            return Err(format!("Unexpected or duplicate bundle path: {name}").into());
        }
        if entry.header().entry_type() != EntryType::Regular
            || entry.header().mode()? != mode(&name)
        {
            return Err(format!("Unexpected bundle member type or mode: {name}").into());
        }
        if name == MANIFEST {
            if entry.size() > MAX_MANIFEST_SIZE {
                return Err("Bundle manifest is too large".into());
            }
            manifest = Some(serde_json::from_reader::<_, Manifest>(entry)?);
        } else {
            let mut reader = DigestReader::new(entry);
            match binary.as_deref_mut().filter(|_| name == BINARY) {
                Some(out) => io::copy(&mut reader, out)?,
                None => io::copy(&mut reader, &mut io::sink())?,
            };
            files.insert(name, reader.finish());
        }
    }
    let mut decoder = archive.into_inner();
    io::copy(&mut decoder, &mut io::sink())?;
    if decoder.into_inner().finish() != expected_digest {
        return Err("Bundle changed during verification".into());
    }
    if !expected.is_empty() {
        return Err(format!("Missing bundle paths: {expected:?}").into());
    }
    let manifest = manifest.ok_or("Missing bundle manifest")?;
    if manifest.build_id != commit {
        return Err("Bundle commit mismatch".into());
    }
    if manifest.platform != PLATFORM
        || manifest.cargo_features != ["http"]
        || manifest.purpose != PURPOSE
    {
        return Err("Unexpected bundle platform, Cargo features, or purpose".into());
    }
    if manifest.files != files {
        return Err("Bundle member SHA-256 mismatch".into());
    }
    Ok(())
}

fn build(repo: &Path, output: &Path) -> Result<()> {
    let distro = fs::read_to_string("/etc/os-release")?;
    if env::consts::ARCH != "x86_64"
        || !distro
            .lines()
            .any(|line| line == "ID=ubuntu" || line == "ID=\"ubuntu\"")
        || !distro
            .lines()
            .any(|line| line == "VERSION_ID=\"24.04\"" || line == "VERSION_ID=24.04")
    {
        return Err("Build the bundle on Ubuntu 24.04 x86-64".into());
    }
    if output.symlink_metadata().is_ok() {
        return Err(format!("Output already exists: {}", output.display()).into());
    }
    let repo = repo.canonicalize()?;
    let commit = exact_checkout(&repo)?;
    let binary = build_binary(&repo)?;
    if exact_checkout(&repo)? != commit {
        return Err("The source checkout changed during the build".into());
    }
    let digest = write_bundle(&repo, commit.clone(), &binary, output)?;
    println!("Built {} from {commit}: {digest}", output.display());
    Ok(())
}

fn install(archive: &Path, commit: &str, digest: &str, output: &Path) -> Result<()> {
    let mut temporary = temporary_output(output)?;
    verify(archive, commit, digest, Some(temporary.as_file_mut()))?;
    temporary
        .as_file()
        .set_permissions(Permissions::from_mode(0o755))?;
    temporary.as_file().sync_all()?;
    temporary.persist_noclobber(output)?;
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match args.as_slice() {
        [action, repo, output] if action == "build" => build(Path::new(repo), Path::new(output)),
        [action, archive, commit, digest] if action == "verify" => {
            verify(
                Path::new(archive),
                commit.to_str().ok_or("Invalid commit")?,
                digest.to_str().ok_or("Invalid digest")?,
                None,
            )?;
            println!("Verified {}", Path::new(archive).display());
            Ok(())
        }
        [action, archive, commit, digest, output] if action == "install" => install(
            Path::new(archive),
            commit.to_str().ok_or("Invalid commit")?,
            digest.to_str().ok_or("Invalid digest")?,
            Path::new(output),
        ),
        [action] if action == "--help" || action == "-h" => {
            println!("{USAGE}");
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMMIT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    #[test]
    fn install_requires_the_expected_bundle_and_preserves_existing_files() -> Result<()> {
        let scratch = tempfile::tempdir()?;
        let root = scratch.path();
        for name in member_paths().filter(|name| name != BINARY) {
            let path = root.join("rust-backend").join(name);
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(path, "nginx config")?;
        }
        let source = root.join("source");
        fs::write(&source, "listener bytes")?;
        let archive = root.join("bundle.tar.gz");
        let digest = write_bundle(root, COMMIT.to_owned(), &source, &archive)?;
        assert!(write_bundle(root, COMMIT.to_owned(), &source, &archive).is_err());
        verify(&archive, COMMIT, &digest, None)?;

        let output = root.join("zulip-http");
        let error = install(&archive, COMMIT, &"0".repeat(64), &output).unwrap_err();
        assert_eq!(error.to_string(), "Bundle SHA-256 mismatch");
        assert!(!output.exists());
        let error = install(&archive, &"b".repeat(40), &digest, &output).unwrap_err();
        assert_eq!(error.to_string(), "Bundle commit mismatch");
        assert!(!output.exists());

        install(&archive, COMMIT, &digest, &output)?;
        assert_eq!(fs::read(&output)?, b"listener bytes");
        assert_eq!(fs::metadata(&output)?.permissions().mode() & 0o777, 0o755);
        fs::write(&output, "existing binary")?;
        assert!(install(&archive, COMMIT, &digest, &output).is_err());
        assert_eq!(fs::read(output)?, b"existing binary");
        Ok(())
    }
}
