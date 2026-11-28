# Standalone tools are tested on the script import path, not as a package.
# ruff: noqa: INP001
import json
import tarfile
from io import BytesIO
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest import TestCase, mock

from build_standalone_bundle import (
    READ_CONFIGS,
    exact_checkout,
    sha256_file,
    verify_bundle,
    write_bundle,
)
from typing_extensions import override

BUILD_ID = "a" * 40


class StandaloneBundleTest(TestCase):
    @override
    def setUp(self) -> None:
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.repo = self.root / "repo"
        snippets = self.repo / "rust-backend/staging/nginx"
        snippets.mkdir(parents=True)
        for name in READ_CONFIGS:
            (snippets / name).write_text(f"# {name}\n")
        (snippets / "unrelated.conf").write_text("# not listed\n")
        self.binary = self.root / "zulip-http"
        self.binary.write_bytes(b"synthetic executable")
        self.out = self.root / "output.tar.gz"

    def test_bundle_contains_only_exact_inputs(self) -> None:
        write_bundle(self.repo, BUILD_ID, self.binary, self.out)
        with tarfile.open(self.out) as bundle:
            self.assertEqual(
                set(bundle.getnames()),
                {"bin/zulip-http", "manifest.json", *(f"staging/nginx/{n}" for n in READ_CONFIGS)},
            )
            binary_entry = bundle.getmember("bin/zulip-http")
            self.assertEqual(binary_entry.mode, 0o755)
            self.assertEqual(binary_entry.uid, 0)
            self.assertEqual(binary_entry.gid, 0)
            manifest_file = bundle.extractfile("manifest.json")
            assert manifest_file is not None
            manifest = json.load(manifest_file)
            self.assertEqual(manifest["build_id"], BUILD_ID)
            self.assertEqual(manifest["platform"], "ubuntu-24.04-x86_64")
            self.assertEqual(manifest["files"]["bin/zulip-http"], sha256_file(self.binary))

    def test_excludes_missing_required_input_without_creating_output(self) -> None:
        (self.repo / "rust-backend/staging/nginx" / READ_CONFIGS[0]).unlink()
        with self.assertRaises(FileNotFoundError):
            write_bundle(self.repo, BUILD_ID, self.binary, self.out)
        self.assertFalse(self.out.exists())

    def test_existing_output_is_not_replaced(self) -> None:
        self.out.write_text("existing artifact")
        with self.assertRaises(FileExistsError):
            write_bundle(self.repo, BUILD_ID, self.binary, self.out)
        self.assertEqual(self.out.read_text(), "existing artifact")

    def test_verifies_without_extracting(self) -> None:
        write_bundle(self.repo, BUILD_ID, self.binary, self.out)
        before = set(self.root.iterdir())
        verify_bundle(self.out, BUILD_ID, sha256_file(self.out))
        self.assertEqual(before, set(self.root.iterdir()))

    def test_wrong_archive_digest_and_commit_are_distinct(self) -> None:
        write_bundle(self.repo, BUILD_ID, self.binary, self.out)
        with self.assertRaisesRegex(ValueError, "Bundle SHA-256 mismatch"):
            verify_bundle(self.out, BUILD_ID, "b" * 64)
        with self.assertRaisesRegex(ValueError, "Bundle commit mismatch"):
            verify_bundle(self.out, "b" * 40, sha256_file(self.out))

    def test_tampered_members_and_extra_paths_are_rejected(self) -> None:
        write_bundle(self.repo, BUILD_ID, self.binary, self.out)
        tampered = self.root / "tampered.tar.gz"
        with tarfile.open(self.out) as reference, tarfile.open(tampered, "w:gz") as output:
            for info in reference.getmembers():
                if info.name == "bin/zulip-http":
                    changed = b"wrong binary"
                    info.size = len(changed)
                    output.addfile(info, BytesIO(changed))
                else:
                    output.addfile(info, reference.extractfile(info))
        with self.assertRaisesRegex(ValueError, "Bundle member SHA-256 mismatch"):
            verify_bundle(tampered, BUILD_ID, sha256_file(tampered))
        duplicate = self.root / "duplicate.tar.gz"
        with tarfile.open(self.out) as reference, tarfile.open(duplicate, "w:gz") as output:
            for info in reference.getmembers():
                output.addfile(info, reference.extractfile(info))
            info = reference.getmember("bin/zulip-http")
            output.addfile(info, reference.extractfile(info))
        with self.assertRaisesRegex(ValueError, "unexpected, or duplicate paths"):
            verify_bundle(duplicate, BUILD_ID, sha256_file(duplicate))

    def test_only_the_clean_root_is_accepted(self) -> None:
        with mock.patch("build_standalone_bundle.git", side_effect=[str(self.repo), "", BUILD_ID]):
            self.assertEqual(exact_checkout(self.repo), BUILD_ID)
        with (
            mock.patch(
                "build_standalone_bundle.git", side_effect=[str(self.repo), " M Cargo.lock"]
            ),
            self.assertRaisesRegex(ValueError, "clean Git checkout"),
        ):
            exact_checkout(self.repo)
        with (
            mock.patch("build_standalone_bundle.git", return_value=str(self.root)),
            self.assertRaisesRegex(ValueError, "root of a Zulip Git checkout"),
        ):
            exact_checkout(self.repo)
