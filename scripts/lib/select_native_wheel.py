"""Verify a native wheel staged in an already trusted Zulip deployment."""

import argparse
import hashlib
import json
import os
import platform
import re
import shutil
import stat
import subprocess
from collections.abc import Callable
from pathlib import Path
from tempfile import TemporaryDirectory
from typing import Any

BUILD_ID = re.compile(r"[0-9a-f]{40}")
SHA256 = re.compile(r"[0-9a-f]{64}")
WHEEL = re.compile(
    r"zulip_backend-[0-9]+(?:\.[0-9]+)+-cp310-abi3-manylinux_2_34_(x86_64|aarch64)\.whl"
)


RELEASE_WHEEL_DIR = "rust-wheels"
GIT_WHEEL_STORE = Path("/srv/zulip-rust-wheels")


def supported_wheel_platform(distro: dict[str, str], machine: str) -> bool:
    return (
        distro.get("ID") == "ubuntu" and distro.get("VERSION_ID") == "24.04" and machine == "x86_64"
    )


def bundled_release_wheel_dir(root: Path) -> Path | None:
    if (root / ".git").exists():
        return None
    bundled = root / RELEASE_WHEEL_DIR
    if bundled.exists() or bundled.is_symlink():
        return bundled
    return None


def git_checkout_build_id(root: Path, git_preexec: Callable[[], None] | None) -> str:
    checkout, build_id = subprocess.check_output(
        ["git", "-C", str(root), "rev-parse", "--show-toplevel", "HEAD"],
        text=True,
        preexec_fn=git_preexec,
    ).splitlines()
    if Path(checkout).resolve() != root:
        raise ValueError("Staged Rust wheel must match the invoking checkout")
    if not BUILD_ID.fullmatch(build_id):
        raise ValueError("Invalid Git build ID")
    return build_id


def _require_trusted_path(path: Path, expected_type: int, owner_uid: int) -> None:
    info = path.lstat()
    if (
        info.st_uid != owner_uid
        or stat.S_IFMT(info.st_mode) != expected_type
        or (info.st_mode & (stat.S_IWGRP | stat.S_IWOTH))
    ):
        raise ValueError(f"Untrusted native wheel store entry: {path}")


def find_git_wheel_dir(
    root: Path,
    store: Path,
    git_preexec: Callable[[], None] | None,
    *,
    owner_uid: int = 0,
) -> Path | None:
    if not store.exists() and not store.is_symlink():
        return None
    # Only the administrator may select binaries for a root-run upgrade.
    _require_trusted_path(store.parent, stat.S_IFDIR, owner_uid)
    _require_trusted_path(store, stat.S_IFDIR, owner_uid)
    wheel_dir = store / git_checkout_build_id(root, git_preexec)
    if not wheel_dir.exists() and not wheel_dir.is_symlink():
        return None
    _require_trusted_path(wheel_dir, stat.S_IFDIR, owner_uid)
    for entry in wheel_dir.iterdir():
        _require_trusted_path(entry, stat.S_IFREG, owner_uid)
    return wheel_dir


def select_wheel(
    root: Path,
    wheel_dir: Path,
    machine: str,
    *,
    git_preexec: Callable[[], None] | None = None,
) -> tuple[Path, str]:
    manifest_path = wheel_dir / "manifest.json"
    if wheel_dir.is_symlink() or manifest_path.is_symlink():
        raise ValueError("Invalid staged Rust wheel directory")
    manifest = json.loads(manifest_path.read_text())
    if (root / ".git").exists():
        build_id = git_checkout_build_id(root, git_preexec)
        if (root / "build_id").exists() and (root / "build_id").read_text().strip() != build_id:
            raise ValueError("Git HEAD and release build ID disagree")
    else:
        build_id = (root / "build_id").read_text().strip()
    return _select_wheel_for_build(wheel_dir, manifest, build_id, machine)


def _select_wheel_for_build(
    wheel_dir: Path, manifest: dict[str, Any], build_id: str, machine: str
) -> tuple[Path, str]:
    if not BUILD_ID.fullmatch(build_id) or manifest["build_id"] != build_id:
        raise ValueError("Staged Rust wheel belongs to a different release commit")
    entries = {}
    for entry in manifest["wheels"]:
        match = WHEEL.fullmatch(entry["file"])
        if not match or not SHA256.fullmatch(entry["sha256"]):
            raise ValueError("Invalid staged Rust wheel metadata")
        arch = match.group(1)
        if arch in entries:
            raise ValueError("Duplicate staged Rust wheel for " + arch)
        entries[arch] = entry
    if machine not in entries:
        raise ValueError(f"No staged wheel for {machine}")
    entry = entries[machine]
    path = wheel_dir / entry["file"]
    if not path.is_file() or path.is_symlink():
        raise ValueError("Missing or invalid staged Rust wheel")
    digest = hashlib.sha256()
    with path.open("rb") as wheel:
        for chunk in iter(lambda: wheel.read(1024 * 1024), b""):
            digest.update(chunk)
    if digest.hexdigest() != entry["sha256"]:
        raise ValueError("Staged Rust wheel checksum mismatch")
    return path, entry["sha256"]


def stage_release_wheel(root: Path, source: Path, machine: str) -> None:
    path, sha256 = select_wheel(root, source, machine)
    dest = root / RELEASE_WHEEL_DIR
    dest.mkdir()
    shutil.copyfile(path, dest / path.name)
    manifest = {
        "build_id": (root / "build_id").read_text().strip(),
        "wheels": [{"file": path.name, "sha256": sha256}],
    }
    (dest / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    select_wheel(root, dest, machine)


def stage_git_wheel(source: Path, store: Path, build_id: str, machine: str) -> Path:
    if not BUILD_ID.fullmatch(build_id):
        raise ValueError("Invalid Git build ID")
    uid = os.geteuid()
    _require_trusted_path(store.parent, stat.S_IFDIR, uid)
    _require_trusted_path(store, stat.S_IFDIR, uid)
    destination = store / build_id
    if destination.exists() or destination.is_symlink():
        raise FileExistsError(destination)
    if source.is_symlink() or (source / "manifest.json").is_symlink():
        raise ValueError("Invalid staged Rust wheel directory")
    manifest = json.loads((source / "manifest.json").read_text())
    wheel, digest = _select_wheel_for_build(source, manifest, build_id, machine)
    with TemporaryDirectory(prefix=".incoming-", dir=store) as scratch:
        incoming = Path(scratch)
        shutil.copyfile(wheel, incoming / wheel.name)
        manifest = {"build_id": build_id, "wheels": [{"file": wheel.name, "sha256": digest}]}
        (incoming / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
        _select_wheel_for_build(incoming, manifest, build_id, machine)
        for entry in incoming.iterdir():
            entry.chmod(0o644)
        incoming.chmod(0o755)
        # Both paths are within the same trusted store. A complete existing
        # package is non-empty and cannot be replaced by a directory rename.
        incoming.rename(destination)
    return destination


def main() -> None:
    parser = argparse.ArgumentParser(description="Stage a verified native wheel in a release tree")
    parser.add_argument("release_root", type=Path)
    parser.add_argument("wheel_dir", type=Path)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument(
        "--check-release-input",
        action="store_true",
        help="Verify an explicit release wheel against the invoking Git checkout without staging",
    )
    mode.add_argument(
        "--git-build-id",
        metavar="SHA",
        help="Stage an exact Git wheel into the existing trusted store at release_root",
    )
    args = parser.parse_args()
    machine = platform.machine()
    if not supported_wheel_platform(platform.freedesktop_os_release(), machine):
        parser.error("staging Rust wheels requires Ubuntu 24.04 x86-64")
    if args.check_release_input:
        root = args.release_root.resolve()
        if not (root / ".git").exists():
            parser.error("release input verification requires a Git checkout")
        try:
            select_wheel(root, args.wheel_dir.absolute(), machine)
        except (OSError, ValueError) as error:
            parser.error(str(error))
    elif args.git_build_id is not None:
        try:
            result = stage_git_wheel(
                args.wheel_dir.absolute(), args.release_root.absolute(), args.git_build_id, machine
            )
        except (OSError, ValueError) as error:
            parser.error(str(error))
        print(result)
    else:
        stage_release_wheel(args.release_root.resolve(), args.wheel_dir.absolute(), machine)


if __name__ == "__main__":
    main()
