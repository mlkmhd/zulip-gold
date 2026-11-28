import hashlib
import json
import os
import platform
import runpy
import shutil
import subprocess
import sys
from pathlib import Path
from tempfile import TemporaryDirectory
from types import ModuleType
from unittest import TestCase, mock, skipUnless

from typing_extensions import override

from scripts.lib import zulip_tools
from scripts.lib.select_native_wheel import (
    RELEASE_WHEEL_DIR,
    find_git_wheel_dir,
    select_wheel,
    stage_git_wheel,
    stage_release_wheel,
    supported_wheel_platform,
)

BUILD_ID = "a" * 40
WHEEL_NAME = "zulip_backend-0.1.0-cp310-abi3-manylinux_2_34_x86_64.whl"
WHEEL_BYTES = b"synthetic wheel"
DIGEST = hashlib.sha256(WHEEL_BYTES).hexdigest()


class ReleaseWheelTest(TestCase):
    @override
    def setUp(self) -> None:
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name) / "release"
        self.root.mkdir()
        (self.root / "build_id").write_text(BUILD_ID + "\n")
        self.source = Path(temp.name) / "source"
        self.source.mkdir()
        (self.source / WHEEL_NAME).write_bytes(WHEEL_BYTES)
        (self.source / "manifest.json").write_text(
            json.dumps({"build_id": BUILD_ID, "wheels": [{"file": WHEEL_NAME, "sha256": DIGEST}]})
        )
        self.bundled = self.root / RELEASE_WHEEL_DIR

    def test_copies_only_verified_files(self) -> None:
        (self.source / "unrelated.txt").touch()
        stage_release_wheel(self.root, self.source, "x86_64")
        self.assertEqual(
            {path.name for path in self.bundled.iterdir()}, {WHEEL_NAME, "manifest.json"}
        )
        self.assertEqual(
            select_wheel(self.root, self.bundled, "x86_64"),
            (self.bundled / WHEEL_NAME, DIGEST),
        )

    def test_rejects_a_wheel_from_another_commit(self) -> None:
        (self.root / "build_id").write_text("b" * 40)
        with self.assertRaisesRegex(ValueError, "different release commit"):
            stage_release_wheel(self.root, self.source, "x86_64")
        self.assertFalse(self.bundled.exists())

    def test_rejects_modified_bundle(self) -> None:
        stage_release_wheel(self.root, self.source, "x86_64")
        (self.bundled / WHEEL_NAME).write_bytes(b"modified")
        with self.assertRaisesRegex(ValueError, "checksum mismatch"):
            select_wheel(self.root, self.bundled, "x86_64")

    def test_does_not_replace_an_existing_bundle(self) -> None:
        self.bundled.mkdir()
        with self.assertRaises(FileExistsError):
            stage_release_wheel(self.root, self.source, "x86_64")
        self.assertEqual(list(self.bundled.iterdir()), [])

    def test_git_verification_uses_the_supplied_process_identity(self) -> None:
        (self.root / ".git").touch()
        (self.root / "build_id").unlink()

        def checkout_owner() -> None:
            return

        with mock.patch(
            "scripts.lib.select_native_wheel.subprocess.check_output",
            return_value=f"{self.root}\n{BUILD_ID}\n",
        ) as git:
            self.assertEqual(
                select_wheel(self.root, self.source, "x86_64", git_preexec=checkout_owner),
                (self.source / WHEEL_NAME, DIGEST),
            )
            git.assert_called_once_with(
                ["git", "-C", str(self.root), "rev-parse", "--show-toplevel", "HEAD"],
                text=True,
                preexec_fn=checkout_owner,
            )

    def test_tarball_rejects_a_build_and_prebuilt_wheel_together(self) -> None:
        root = Path(__file__).resolve().parents[2]
        result = subprocess.run(
            [
                str(root / "tools/build-release-tarball"),
                "--build-rust-wheel",
                "--rust-wheel-dir",
                str(self.source),
                "test-wheel",
            ],
            cwd=self.root,
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("Usage:", result.stderr)

    @skipUnless(
        sys.platform == "linux"
        and Path("/etc/os-release").is_file()
        and supported_wheel_platform(platform.freedesktop_os_release(), platform.machine()),
        "native release input preflight requires Ubuntu 24.04 x86-64",
    )
    def test_tarball_rejects_invalid_release_input_before_archive(self) -> None:
        repo = Path(__file__).resolve().parents[2]
        checkout = self.root.parent / "checkout"
        checkout.mkdir()
        selector = checkout / "scripts/lib/select_native_wheel.py"
        selector.parent.mkdir(parents=True)
        shutil.copyfile(repo / "scripts/lib/select_native_wheel.py", selector)
        subprocess.run(["git", "init", "--quiet", str(checkout)], check=True)
        subprocess.run(["git", "add", str(selector)], cwd=checkout, check=True)
        subprocess.run(
            [
                "git",
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.test",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
                "commit",
                "--quiet",
                "-m",
                "Synthetic release input fixture",
            ],
            cwd=checkout,
            check=True,
        )
        build_id = subprocess.check_output(
            ["git", "rev-parse", "HEAD"], cwd=checkout, text=True
        ).strip()
        preflight = [sys.executable, str(selector), "--check-release-input", ".", str(self.source)]
        archive = [
            str(repo / "tools/build-release-tarball"),
            "--rust-wheel-dir",
            str(self.source),
            "test-wheel",
        ]
        output = self.root.parent / "output"
        output.mkdir()
        env = {**os.environ, "OUTPUT_DIR": str(output)}

        for claimed, blob, error in (
            (BUILD_ID, WHEEL_BYTES, "different release commit"),
            (build_id, b"corrupt test wheel", "checksum mismatch"),
        ):
            with self.subTest(error=error):
                (self.source / "manifest.json").write_text(
                    json.dumps(
                        {"build_id": claimed, "wheels": [{"file": WHEEL_NAME, "sha256": DIGEST}]}
                    )
                )
                (self.source / WHEEL_NAME).write_bytes(blob)
                result = subprocess.run(
                    archive, cwd=checkout, env=env, capture_output=True, text=True, check=False
                )
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(error, result.stderr)
                self.assertNotIn("git archive", result.stderr)
                self.assertEqual(list(output.iterdir()), [])

        (self.source / WHEEL_NAME).write_bytes(WHEEL_BYTES)
        subprocess.run(preflight, cwd=checkout, env=env, check=True)
        self.assertFalse((checkout / RELEASE_WHEEL_DIR).exists())
        self.assertEqual(list(output.iterdir()), [])

    def test_tarball_upgrade_checks_bundled_wheel_before_system_updates(self) -> None:
        class BeforeSystemUpdateError(Exception):
            pass

        repo = Path(__file__).resolve().parents[2]
        upgrade = repo / "scripts/lib/upgrade-zulip-stage-3"
        version = ModuleType("version")
        version.__dict__["ZULIP_VERSION"] = "13.test"
        check_wheel = [
            str(self.root / "scripts/lib/create-production-venv"),
            str(self.root),
            "--check-rust-wheel",
        ]
        apt = ["apt-get", "update"]

        def run_command(command: list[str]) -> int:
            if command == check_wheel:
                select_wheel(self.root, self.bundled, "x86_64")
                return 0
            if command == apt:
                raise BeforeSystemUpdateError
            self.fail(f"Unexpected system command: {command}")

        for state, machine, expected, failure in (
            ("absent", "x86_64", [apt], BeforeSystemUpdateError),
            ("valid", "x86_64", [check_wheel, apt], BeforeSystemUpdateError),
            ("corrupt", "x86_64", [check_wheel], ValueError),
        ):
            if state == "valid" and not self.bundled.exists():
                stage_release_wheel(self.root, self.source, "x86_64")
            if state == "corrupt":
                (self.bundled / WHEEL_NAME).write_bytes(b"corrupt")
            with (
                self.subTest(state=state, machine=machine),
                mock.patch.object(sys, "argv", [str(upgrade), str(self.root)]),
                mock.patch.dict(sys.modules, {"version": version}),
                mock.patch.object(sys, "path", sys.path[:]),
                mock.patch.dict(os.environ),
                mock.patch.object(os, "chdir"),
                mock.patch.object(os, "umask"),
                mock.patch.object(zulip_tools, "assert_running_as_root"),
                mock.patch.object(zulip_tools, "get_config_file"),
                mock.patch.object(zulip_tools, "get_config", return_value=False),
                mock.patch.object(zulip_tools, "parse_version_from", return_value="12.test"),
                mock.patch.object(
                    platform,
                    "freedesktop_os_release",
                    return_value={"ID": "ubuntu", "VERSION_ID": "24.04"},
                ),
                mock.patch.object(platform, "machine", return_value=machine),
                mock.patch.object(subprocess, "check_call", side_effect=run_command) as command,
                self.assertRaises(failure),
            ):
                runpy.run_path(str(upgrade), run_name="__main__")
            self.assertEqual(command.call_args_list, [mock.call(argv) for argv in expected])

    def test_automatic_build_skips_without_touching_the_output(self) -> None:
        root = Path(__file__).resolve().parents[2]
        output = self.root / "built-wheels"
        result = subprocess.run(
            [
                sys.executable,
                str(root / "rust-backend/tools/build_portable_wheel.py"),
                "--if-ready",
                "--maturin",
                str(self.root / "missing-maturin"),
                "--output",
                str(output),
            ],
            cwd=self.root,
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Skipping bundled Rust wheel:", result.stderr)
        self.assertFalse(output.exists())


class GitWheelStoreTest(TestCase):
    @override
    def setUp(self) -> None:
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.base = Path(temp.name)
        self.root = self.base / "checkout"
        self.store = self.base / "zulip-rust-wheels"
        patcher = mock.patch(
            "scripts.lib.select_native_wheel.git_checkout_build_id", return_value=BUILD_ID
        )
        self.git_checkout_build_id = patcher.start()
        self.addCleanup(patcher.stop)

    def select(self, *, owner_uid: int | None = None) -> Path | None:
        return find_git_wheel_dir(
            self.root,
            self.store,
            None,
            owner_uid=owner_uid if owner_uid is not None else os.getuid(),
        )

    def stage(self, build_id: str = BUILD_ID) -> Path:
        wheel_dir = self.store / build_id
        self.store.mkdir(mode=0o755, exist_ok=True)
        wheel_dir.mkdir(mode=0o755)
        (wheel_dir / "manifest.json").write_text(
            json.dumps({"build_id": build_id, "wheels": [{"file": WHEEL_NAME, "sha256": DIGEST}]})
        )
        (wheel_dir / WHEEL_NAME).write_bytes(WHEEL_BYTES)
        for entry in wheel_dir.iterdir():
            entry.chmod(0o644)
        return wheel_dir

    def test_stage_publishes_only_the_verified_exact_commit(self) -> None:
        source = self.stage()
        incoming = self.base / "incoming"
        source.rename(incoming)
        (incoming / "ignore").touch()
        exact = stage_git_wheel(incoming, self.store, BUILD_ID, "x86_64")
        self.assertEqual(exact, self.store / BUILD_ID)
        self.assertEqual(self.select(), exact)
        self.assertEqual({file.name for file in exact.iterdir()}, {WHEEL_NAME, "manifest.json"})
        self.assertEqual((exact / WHEEL_NAME).read_bytes(), WHEEL_BYTES)
        self.assertEqual(list(self.store.iterdir()), [exact])
        with self.assertRaises(FileExistsError):
            stage_git_wheel(incoming, self.store, BUILD_ID, "x86_64")
        self.assertEqual((exact / WHEEL_NAME).read_bytes(), WHEEL_BYTES)

    def test_stage_rejects_corrupt_wheel_and_wrong_commit_before_publication(self) -> None:
        source = self.stage()
        incoming = self.base / "incoming"
        source.rename(incoming)
        with self.assertRaisesRegex(ValueError, "different release commit"):
            stage_git_wheel(incoming, self.store, "b" * 40, "x86_64")
        (incoming / WHEEL_NAME).write_bytes(b"corrupt")
        with self.assertRaisesRegex(ValueError, "checksum mismatch"):
            stage_git_wheel(incoming, self.store, BUILD_ID, "x86_64")
        self.assertEqual(list(self.store.iterdir()), [])

    def test_stage_revalidates_the_copy_and_leaves_no_incomplete_entry(self) -> None:
        source = self.stage()
        incoming = self.base / "incoming"
        source.rename(incoming)

        def copy_corrupt_wheel(_source: Path, destination: Path) -> None:
            destination.write_bytes(b"corrupted during copy")

        with (
            mock.patch("scripts.lib.select_native_wheel.shutil.copyfile", copy_corrupt_wheel),
            self.assertRaisesRegex(ValueError, "checksum mismatch"),
        ):
            stage_git_wheel(incoming, self.store, BUILD_ID, "x86_64")
        self.assertEqual(list(self.store.iterdir()), [])

    def test_missing_store_does_not_read_git(self) -> None:
        self.assertIsNone(self.select())
        self.git_checkout_build_id.assert_not_called()

    def test_store_does_not_fall_back_to_another_commit(self) -> None:
        self.stage("b" * 40)
        self.assertIsNone(self.select())

    def test_finds_only_exact_commit_in_trusted_store(self) -> None:
        self.stage("b" * 40)
        exact = self.stage()
        self.assertEqual(self.select(), exact)
        self.git_checkout_build_id.assert_called_once_with(self.root, None)

    def test_rejects_wrong_owner(self) -> None:
        self.stage()
        with self.assertRaisesRegex(ValueError, "Untrusted native wheel store entry"):
            self.select(owner_uid=os.getuid() + 1)

    def test_rejects_writable_manifest(self) -> None:
        exact = self.stage()
        (exact / "manifest.json").chmod(0o664)
        with self.assertRaisesRegex(ValueError, "Untrusted native wheel store entry"):
            self.select()

    def test_rejects_symlinked_store(self) -> None:
        self.stage()
        alias = self.base / "actual"
        self.store.rename(alias)
        self.store.symlink_to(alias)
        with self.assertRaisesRegex(ValueError, "Untrusted native wheel store entry"):
            self.select()
