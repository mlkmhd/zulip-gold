import itertools
from unittest import SkipTest, mock

from zerver.lib import email_mirror
from zerver.lib.email_mirror import _assemble_mirrored_email
from zerver.lib.test_classes import ZulipTestCase


class MirroredAssemblyRustTest(ZulipTestCase):
    def test_unicode_budgets_and_attachments_match_python(self) -> None:
        backend = email_mirror._rust_mirrored_assembly
        if backend is None:
            raise SkipTest("Rust mirrored email assembly unavailable")
        witness = mock.Mock(wraps=backend.assemble_prepared_mirrored_email)
        for preamble, body, postamble, limit in itertools.product(
            ("", "**From:** آزمایش\n\n"),
            ("", "کوتاه🙂", "آ\ud800ب\udfff🙂" * 12, "x" * 80),
            ("", "\n[گزارش](/user_uploads/fixture)", "\n" + "س" * 60),
            (-30, -1, 0, 1, 17, 19, 21, 40, 80, 200, 1 << 80),
        ):
            with mock.patch.object(email_mirror, "_rust_mirrored_assembly", None):
                expected = _assemble_mirrored_email(preamble, body, postamble, limit)
            with mock.patch.object(backend, "assemble_prepared_mirrored_email", witness):
                result = _assemble_mirrored_email(preamble, body, postamble, limit)
            self.assertEqual(result, expected)
            witness.assert_called_with(preamble, body, postamble, limit, "\n[message truncated]")
