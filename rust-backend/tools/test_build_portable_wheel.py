# Standalone tools are tested on the script import path, not as a package.
# ruff: noqa: INP001
import tarfile
from io import BytesIO
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest import TestCase

from build_portable_wheel import unpack_source


class PortableWheelSourceTest(TestCase):
    def test_archive_source_gets_fresh_mtime_without_changing_content(self) -> None:
        with TemporaryDirectory() as scratch:
            root = Path(scratch)
            archive = root / "source.tar"
            dest = root / "unpacked"
            dest.mkdir()
            payload = b"fn demo() -> bool { true }\n"
            member = tarfile.TarInfo("rust-backend/src/lib.rs")
            member.mtime = 12345
            member.size = len(payload)
            with tarfile.open(archive, "w") as bundle:
                bundle.addfile(member, BytesIO(payload))

            unpack_source(archive, dest)

            source = dest / member.name
            self.assertEqual(source.read_bytes(), payload)
            self.assertGreaterEqual(source.stat().st_mtime, archive.stat().st_mtime)
