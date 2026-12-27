use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::error::Error;
#[cfg(target_os = "linux")]
use std::fs::OpenOptions;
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
  zulip-http-bundle install ARCHIVE COMMIT SHA256 BINARY_PATH
  zulip-http-bundle build-runtime REPO OUTPUT
  zulip-http-bundle verify-runtime ARCHIVE COMMIT SHA256
  zulip-http-bundle install-runtime ARCHIVE COMMIT SHA256 BIN_DIRECTORY";

const RUNTIME_PURPOSE: &str = "native Compose runtime executables";
const RUNTIME_BUILD_GROUPS: [(&str, &[&str]); 2] = [
    (
        "database-admin,search-worker",
        &["zulip-db", "zulip-search-worker"],
    ),
    (
        "http,event-notice-worker,native-email-worker",
        &[
            "zulip-http",
            "zulip-activity-worker",
            "zulip-event-notice-worker",
            "zulip-scheduled-worker",
            "zulip-native-email-worker",
        ],
    ),
];

#[derive(Clone, Copy)]
enum BundleKind {
    Listener,
    Runtime,
}

impl BundleKind {
    fn files(self) -> Vec<String> {
        match self {
            Self::Listener => member_paths().collect(),
            Self::Runtime => RUNTIME_BUILD_GROUPS
                .iter()
                .flat_map(|(_, binaries)| binaries.iter().map(|name| format!("bin/{name}")))
                .collect(),
        }
    }

    fn features(self) -> Vec<String> {
        match self {
            Self::Listener => vec!["http".to_owned()],
            Self::Runtime => RUNTIME_BUILD_GROUPS
                .iter()
                .flat_map(|(features, _)| features.split(',').map(str::to_owned))
                .collect(),
        }
    }

    fn platform(self) -> String {
        match self {
            Self::Listener => PLATFORM.to_owned(),
            Self::Runtime => format!("debian-13-{}", env::consts::ARCH),
        }
    }

    fn purpose(self) -> &'static str {
        match self {
            Self::Listener => PURPOSE,
            Self::Runtime => RUNTIME_PURPOSE,
        }
    }
}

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
    if path.starts_with("bin/") {
        0o755
    } else {
        0o644
    }
}

fn temporary_output(output: &Path) -> io::Result<NamedTempFile> {
    NamedTempFile::new_in(output_parent(output))
}

fn output_parent(output: &Path) -> &Path {
    output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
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

fn build_binaries(
    kind: BundleKind,
    repo: &Path,
    features: &str,
    names: &[&str],
) -> Result<BTreeMap<String, PathBuf>> {
    let manifest = repo.join("rust-backend/Cargo.toml");
    let mut command = Command::new("cargo");
    command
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
            features,
            "--message-format=json-render-diagnostics",
        ])
        .arg("--manifest-path")
        .arg(&manifest)
        .stderr(Stdio::inherit());
    if matches!(kind, BundleKind::Runtime) {
        command.args([
            "--target",
            &format!("{}-unknown-linux-gnu", env::consts::ARCH),
        ]);
    }
    for name in names {
        command.args(["--bin", name]);
    }
    let output = command.output()?;
    let mut binaries = BTreeMap::new();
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
            && let Some(name) = event["target"]["name"]
                .as_str()
                .filter(|name| names.contains(name))
            && event["manifest_path"].as_str().map(Path::new) == Some(manifest.as_path())
            && let Some(executable) = event["executable"].as_str()
            && binaries
                .insert(name.to_owned(), PathBuf::from(executable))
                .is_some()
        {
            return Err(format!("Cargo produced multiple executable files for {name}").into());
        }
    }
    if !output.status.success() {
        return Err(format!("Cargo build failed with {}", output.status).into());
    }
    if binaries.len() != names.len() || !binaries.values().all(|binary| binary.is_file()) {
        return Err("Cargo did not produce all expected executables".into());
    }
    Ok(binaries)
}

fn write_bundle(
    kind: BundleKind,
    repo: &Path,
    commit: String,
    binaries: &BTreeMap<String, PathBuf>,
    output: &Path,
) -> Result<String> {
    let mut temporary = temporary_output(output)?;
    let encoder = GzEncoder::new(temporary.as_file_mut(), Compression::default());
    let mut archive = Builder::new(encoder);
    let mut manifest = Manifest {
        build_id: commit,
        platform: kind.platform(),
        cargo_features: kind.features(),
        purpose: kind.purpose().to_owned(),
        files: BTreeMap::new(),
    };
    for name in kind.files() {
        let path = if let Some(binary) = name.strip_prefix("bin/") {
            binaries
                .get(binary)
                .ok_or_else(|| format!("Missing built executable {binary}"))?
                .clone()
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
    kind: BundleKind,
    archive: &Path,
    commit: &str,
    expected_digest: &str,
    mut extract: impl FnMut(&str, &mut dyn Read) -> Result<()>,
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

    let mut expected = kind
        .files()
        .into_iter()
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
            extract(&name, &mut reader)?;
            io::copy(&mut reader, &mut io::sink())?;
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
    if manifest.platform != kind.platform()
        || manifest.cargo_features != kind.features()
        || manifest.purpose != kind.purpose()
    {
        return Err("Unexpected bundle platform, Cargo features, or purpose".into());
    }
    if manifest.files != files {
        return Err("Bundle member SHA-256 mismatch".into());
    }
    Ok(())
}

fn build(kind: BundleKind, repo: &Path, output: &Path) -> Result<()> {
    let distro = fs::read_to_string("/etc/os-release")?;
    let matches = |key, value| {
        distro.lines().any(|line| {
            line.strip_prefix(key)
                .and_then(|rest| rest.strip_prefix('='))
                .is_some_and(|rest| rest.trim_matches('"') == value)
        })
    };
    let groups: &[(&str, &[&str])] = match kind {
        BundleKind::Listener
            if env::consts::ARCH == "x86_64"
                && matches("ID", "ubuntu")
                && matches("VERSION_ID", "24.04") =>
        {
            &[("http", &["zulip-http"])]
        }
        BundleKind::Runtime
            if matches!(env::consts::ARCH, "x86_64" | "aarch64")
                && matches("ID", "debian")
                && matches("VERSION_ID", "13") =>
        {
            &RUNTIME_BUILD_GROUPS
        }
        BundleKind::Listener => return Err("Build the bundle on Ubuntu 24.04 x86-64".into()),
        BundleKind::Runtime => {
            return Err("Build the native runtime bundle on Debian 13 for x86-64 or ARM64".into());
        }
    };
    if output.symlink_metadata().is_ok() {
        return Err(format!("Output already exists: {}", output.display()).into());
    }
    let repo = repo.canonicalize()?;
    let commit = exact_checkout(&repo)?;
    let mut binaries = BTreeMap::new();
    for (features, names) in groups {
        binaries.extend(build_binaries(kind, &repo, features, names)?);
    }
    if exact_checkout(&repo)? != commit {
        return Err("The source checkout changed during the build".into());
    }
    let digest = write_bundle(kind, &repo, commit.clone(), &binaries, output)?;
    println!("Built {} from {commit}: {digest}", output.display());
    Ok(())
}

fn install(archive: &Path, commit: &str, digest: &str, output: &Path) -> Result<()> {
    let mut temporary = temporary_output(output)?;
    verify(
        BundleKind::Listener,
        archive,
        commit,
        digest,
        |name, reader| {
            if name == BINARY {
                io::copy(reader, temporary.as_file_mut())?;
            }
            Ok(())
        },
    )?;
    temporary
        .as_file()
        .set_permissions(Permissions::from_mode(0o755))?;
    temporary.as_file().sync_all()?;
    temporary.persist_noclobber(output)?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn install_runtime(archive: &Path, commit: &str, digest: &str, output: &Path) -> Result<()> {
    let temporary = tempfile::Builder::new()
        .prefix(".zulip-runtime.")
        .tempdir_in(output_parent(output))?;
    verify(
        BundleKind::Runtime,
        archive,
        commit,
        digest,
        |name, reader| {
            let binary = name
                .strip_prefix("bin/")
                .expect("verified runtime archive path");
            let mut file = OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(temporary.path().join(binary))?;
            io::copy(reader, &mut file)?;
            file.set_permissions(Permissions::from_mode(0o755))?;
            file.sync_all()?;
            Ok(())
        },
    )?;
    fs::set_permissions(temporary.path(), Permissions::from_mode(0o755))?;
    File::open(temporary.path())?.sync_all()?;
    rustix::fs::renameat_with(
        rustix::fs::CWD,
        temporary.path(),
        rustix::fs::CWD,
        output,
        rustix::fs::RenameFlags::NOREPLACE,
    )?;
    File::open(output_parent(output))?.sync_all()?;
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn install_runtime(_: &Path, _: &str, _: &str, _: &Path) -> Result<()> {
    Err("Install the native runtime bundle on Linux".into())
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match args.as_slice() {
        [action, repo, output] if action == "build" || action == "build-runtime" => {
            let kind = if action == "build" {
                BundleKind::Listener
            } else {
                BundleKind::Runtime
            };
            build(kind, Path::new(repo), Path::new(output))
        }
        [action, archive, commit, digest] if action == "verify" || action == "verify-runtime" => {
            let kind = if action == "verify" {
                BundleKind::Listener
            } else {
                BundleKind::Runtime
            };
            verify(
                kind,
                Path::new(archive),
                commit.to_str().ok_or("Invalid commit")?,
                digest.to_str().ok_or("Invalid digest")?,
                |_, _| Ok(()),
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
        [action, archive, commit, digest, output] if action == "install-runtime" => {
            install_runtime(
                Path::new(archive),
                commit.to_str().ok_or("Invalid commit")?,
                digest.to_str().ok_or("Invalid digest")?,
                Path::new(output),
            )
        }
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
        let programs = BTreeMap::from([("zulip-http".to_owned(), source)]);
        let digest = write_bundle(
            BundleKind::Listener,
            root,
            COMMIT.to_owned(),
            &programs,
            &archive,
        )?;
        assert!(
            write_bundle(
                BundleKind::Listener,
                root,
                COMMIT.to_owned(),
                &programs,
                &archive
            )
            .is_err()
        );
        verify(BundleKind::Listener, &archive, COMMIT, &digest, |_, _| {
            Ok(())
        })?;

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

    #[cfg(target_os = "linux")]
    #[test]
    fn installs_the_native_runtime_as_an_atomic_directory() -> Result<()> {
        let scratch = tempfile::tempdir()?;
        let root = scratch.path();
        let mut programs = BTreeMap::new();
        for name in BundleKind::Runtime.files() {
            let binary = name.strip_prefix("bin/").unwrap();
            let source = root.join(binary);
            fs::write(&source, format!("runtime executable {binary}"))?;
            programs.insert(binary.to_owned(), source);
        }
        let archive = root.join("runtime.tar.gz");
        let digest = write_bundle(
            BundleKind::Runtime,
            root,
            COMMIT.to_owned(),
            &programs,
            &archive,
        )?;
        assert!(
            verify(BundleKind::Listener, &archive, COMMIT, &digest, |_, _| Ok(
                ()
            ))
            .is_err()
        );

        let installed = root.join("installed");
        assert!(install_runtime(&archive, COMMIT, &"0".repeat(64), &installed).is_err());
        assert!(!installed.exists());
        assert!(install_runtime(&archive, &"b".repeat(40), &digest, &installed).is_err());
        assert!(!installed.exists());
        fs::create_dir(&installed)?;
        assert!(install_runtime(&archive, COMMIT, &digest, &installed).is_err());
        assert_eq!(fs::read_dir(&installed)?.count(), 0);
        fs::remove_dir(&installed)?;

        install_runtime(&archive, COMMIT, &digest, &installed)?;
        assert_eq!(fs::read_dir(&installed)?.count(), programs.len());
        assert_eq!(
            fs::metadata(&installed)?.permissions().mode() & 0o777,
            0o755
        );
        for (binary, source) in programs {
            let output = installed.join(binary);
            assert_eq!(fs::read(&output)?, fs::read(source)?);
            assert_eq!(fs::metadata(output)?.permissions().mode() & 0o777, 0o755);
        }
        Ok(())
    }
}
