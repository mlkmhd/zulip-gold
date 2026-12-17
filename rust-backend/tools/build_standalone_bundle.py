#!/usr/bin/env python3
"""Build an offline release bundle for the staged Zulip read pilots."""

import argparse
import hashlib
import json
import os
import platform
import re
import subprocess
import tarfile
from io import BytesIO
from pathlib import Path
from tempfile import TemporaryDirectory

READ_CONFIGS = (
    "alert-words-map.conf",
    "alert-words-routes.conf",
    "attachments-map.conf",
    "attachments-routes.conf",
    "bot-storage-map.conf",
    "bot-storage-routes.conf",
    "channel-folders-map.conf",
    "channel-folders-routes.conf",
    "channel-details-map.conf",
    "channel-details-routes.conf",
    "channel-id-map.conf",
    "channel-id-routes.conf",
    "channel-list-map.conf",
    "channel-list-routes.conf",
    "channel-members-map.conf",
    "channel-members-routes.conf",
    "channel-topics-map.conf",
    "channel-topics-routes.conf",
    "drafts-map.conf",
    "drafts-routes.conf",
    "linkifiers-map.conf",
    "linkifiers-routes.conf",
    "navigation-views-map.conf",
    "navigation-views-routes.conf",
    "profile-fields-map.conf",
    "profile-fields-routes.conf",
    "read-receipts-map.conf",
    "read-receipts-routes.conf",
    "realm-assets-map.conf",
    "realm-assets-routes.conf",
    "realm-domains-map.conf",
    "realm-domains-routes.conf",
    "realm-emoji-map.conf",
    "realm-emoji-routes.conf",
    "reminders-map.conf",
    "reminders-routes.conf",
    "saved-snippets-map.conf",
    "saved-snippets-routes.conf",
    "saved-snippets-web-map.conf",
    "saved-snippets-web-routes.conf",
    "scheduled-messages-map.conf",
    "scheduled-messages-routes.conf",
    "subscribed-channels-map.conf",
    "subscribed-channels-routes.conf",
    "subscription-status-map.conf",
    "subscription-status-routes.conf",
    "user-group-details-map.conf",
    "user-group-details-routes.conf",
    "user-group-membership-map.conf",
    "user-group-membership-routes.conf",
    "user-groups-map.conf",
    "user-groups-routes.conf",
    "user-status-map.conf",
    "user-status-routes.conf",
)


def git(repo: Path, *args: str) -> str:
    return subprocess.check_output(["git", "-C", str(repo), *args], text=True).strip()


def exact_checkout(repo: Path) -> str:
    if Path(git(repo, "rev-parse", "--show-toplevel")).resolve() != repo:
        raise ValueError("The source must be the root of a Zulip Git checkout")
    if git(repo, "status", "--porcelain", "--untracked-files=all"):
        raise ValueError("Build from a clean Git checkout")
    return git(repo, "rev-parse", "HEAD")


def build_binary(repo: Path) -> Path:
    manifest = repo / "rust-backend/Cargo.toml"
    env = {**os.environ, "CARGO_NET_OFFLINE": "true", "RUSTUP_AUTO_INSTALL": "0"}
    command = [
        "cargo",
        "build",
        "--locked",
        "--offline",
        "--release",
        "--no-default-features",
        "--features",
        "http",
        "--bin",
        "zulip-http",
        "--message-format=json-render-diagnostics",
        "--manifest-path",
        str(manifest),
    ]
    result = subprocess.run(
        command, cwd=repo, env=env, text=True, stdout=subprocess.PIPE, check=True
    )
    binaries = []
    for line in result.stdout.splitlines():
        event = json.loads(line)
        if (
            event.get("reason") == "compiler-artifact"
            and event.get("manifest_path") == str(manifest)
            and event["target"]["name"] == "zulip-http"
            and event.get("executable")
        ):
            binaries.append(Path(event["executable"]))
    if len(binaries) != 1 or not binaries[0].is_file():
        raise ValueError("Cargo did not produce the expected zulip-http executable")
    return binaries[0]


def sha256_file(path: Path) -> str:
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def write_bundle(repo: Path, commit: str, binary: Path, output: Path) -> None:
    directory = repo / "rust-backend/staging/nginx"
    files = {"bin/zulip-http": binary}
    files.update({f"staging/nginx/{name}": directory / name for name in READ_CONFIGS})
    metadata = {
        "build_id": commit,
        "platform": "ubuntu-24.04-x86_64",
        "cargo_features": ["http"],
        "purpose": "staged read pilots; not an installation or route activation",
        "files": {name: sha256_file(path) for name, path in files.items()},
    }
    encoded = (json.dumps(metadata, indent=2, sort_keys=True) + "\n").encode()
    with TemporaryDirectory(prefix=".zulip-http-bundle-", dir=output.parent) as scratch:
        temporary = Path(scratch) / "bundle.tar.gz"
        with tarfile.open(temporary, mode="w:gz") as bundle:
            for name, path in files.items():
                mode = 0o755 if name == "bin/zulip-http" else 0o644
                entry = tarfile.TarInfo(name)
                entry.mode = mode
                entry.size = path.stat().st_size
                with path.open("rb") as source:
                    bundle.addfile(entry, source)
            entry = tarfile.TarInfo("manifest.json")
            entry.mode = 0o644
            entry.size = len(encoded)
            bundle.addfile(entry, BytesIO(encoded))
        os.link(temporary, output)


def verify_bundle(archive: Path, expected_commit: str, expected_sha256: str) -> None:
    if not re.fullmatch(r"[0-9a-f]{40}", expected_commit):
        raise ValueError("Expected a full lowercase Git commit ID")
    if not re.fullmatch(r"[0-9a-f]{64}", expected_sha256):
        raise ValueError("Expected a full lowercase SHA-256 digest")
    files = {"bin/zulip-http", *(f"staging/nginx/{name}" for name in READ_CONFIGS)}
    allowed = files | {"manifest.json"}
    with archive.open("rb") as source:
        if hashlib.file_digest(source, "sha256").hexdigest() != expected_sha256:
            raise ValueError("Bundle SHA-256 mismatch")
        source.seek(0)
        with tarfile.open(fileobj=source, mode="r:gz") as bundle:
            members = bundle.getmembers()
            names = {member.name for member in members}
            if len(members) != len(allowed) or names != allowed:
                raise ValueError("Bundle has missing, unexpected, or duplicate paths")
            for member in members:
                mode = 0o755 if member.name == "bin/zulip-http" else 0o644
                if member.type != tarfile.REGTYPE or member.mode != mode:
                    raise ValueError(f"Bundle has an unexpected member type or mode: {member.name}")
            manifest = bundle.getmember("manifest.json")
            if manifest.size > 8192:
                raise ValueError("Bundle manifest is too large")
            manifest_record = bundle.extractfile(manifest)
            assert manifest_record is not None
            with manifest_record:
                metadata = json.load(manifest_record)
            if not isinstance(metadata, dict) or metadata.get("build_id") != expected_commit:
                raise ValueError("Bundle commit mismatch")
            if metadata.get("platform") != "ubuntu-24.04-x86_64":
                raise ValueError("Bundle platform mismatch")
            if metadata.get("cargo_features") != ["http"]:
                raise ValueError("Bundle cargo features mismatch")
            digests = metadata.get("files")
            if not isinstance(digests, dict) or digests.keys() != files:
                raise ValueError("Bundle manifest does not describe the expected files")
            for name in sorted(files):
                member_data = bundle.extractfile(name)
                assert member_data is not None
                with member_data:
                    digest = hashlib.sha256()
                    while chunk := member_data.read(1024 * 1024):
                        digest.update(chunk)
                    if digest.hexdigest() != digests[name]:
                        raise ValueError(f"Bundle member SHA-256 mismatch: {name}")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", type=Path, default=Path.cwd())
    action = parser.add_mutually_exclusive_group(required=True)
    action.add_argument("--output", type=Path, help="New bundle tar.gz path")
    action.add_argument(
        "--verify", type=Path, help="Verify an existing bundle without extracting it"
    )
    parser.add_argument("--expected-commit", help="Full Git commit to verify")
    parser.add_argument("--expected-sha256", help="Expected bundle SHA-256 from a trusted source")
    args = parser.parse_args()
    if args.verify is not None:
        if args.expected_commit is None or args.expected_sha256 is None:
            parser.error("--verify requires --expected-commit and --expected-sha256")
        try:
            verify_bundle(args.verify, args.expected_commit, args.expected_sha256)
        except (OSError, ValueError, tarfile.TarError) as error:
            parser.exit(1, f"{error}\n")
        print(f"Verified {args.verify} from {args.expected_commit}: {args.expected_sha256}")
        return
    if args.expected_commit is not None or args.expected_sha256 is not None:
        parser.error("--expected-commit and --expected-sha256 are only used with --verify")
    repo = args.repo.resolve()
    output = args.output.absolute()
    try:
        distro = platform.freedesktop_os_release()
        if (
            distro.get("ID") != "ubuntu"
            or distro.get("VERSION_ID") != "24.04"
            or platform.machine() != "x86_64"
        ):
            raise ValueError("Build the bundle on Ubuntu 24.04 x86-64")
        if output.exists() or output.is_symlink():
            raise FileExistsError(output)
        commit = exact_checkout(repo)
        binary = build_binary(repo)
        if exact_checkout(repo) != commit:
            raise ValueError("The source checkout changed during the build")
        write_bundle(repo, commit, binary, output)
    except (OSError, subprocess.CalledProcessError, ValueError) as error:
        parser.exit(1, f"{error}\n")
    print(f"Built {output} from {commit}: {sha256_file(output)}")


if __name__ == "__main__":
    main()
