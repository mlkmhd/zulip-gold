#!/usr/bin/env python3
"""Build an offline release bundle for the three staged Zulip read pilots."""

import argparse
import hashlib
import json
import os
import platform
import subprocess
import tarfile
from io import BytesIO
from pathlib import Path
from tempfile import TemporaryDirectory

READ_CONFIGS = (
    "realm-domains-map.conf",
    "realm-domains-routes.conf",
    "saved-snippets-map.conf",
    "saved-snippets-routes.conf",
    "saved-snippets-web-map.conf",
    "saved-snippets-web-routes.conf",
    "scheduled-messages-map.conf",
    "scheduled-messages-routes.conf",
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


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", type=Path, default=Path.cwd())
    parser.add_argument("--output", type=Path, required=True, help="New bundle tar.gz path")
    args = parser.parse_args()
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
