# Standalone tools are tested on the script import path, not as a package.
# ruff: noqa: INP001
import json
import tarfile
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest import TestCase, mock

from build_standalone_bundle import READ_CONFIGS, exact_checkout, sha256_file, write_bundle

BUILD_ID = "a" * 40


class StandaloneBundleTest(TestCase):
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
