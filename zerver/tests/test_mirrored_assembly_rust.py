import itertools
from unittest import SkipTest, mock

from typing_extensions import override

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

    def test_render_input_preserves_blank_and_unicode_headers(self) -> None:
        backend = email_mirror._rust_mirrored_assembly
        if backend is None or not hasattr(backend, "finish_prepared_mirrored_body"):
            raise SkipTest("Rust mirrored email rendering unavailable")
        blank_characters = tuple(chr(cp) for cp in range(0x3100) if chr(cp).isspace())
        bodies = (
            "",
            "".join(blank_characters),
            *blank_characters,
            "a",
            "فارسی🙂",
            "\u200b",
            "\ufeff",
            " \ud800 ",
            "\udfff\n",
            "line\r",
            "line\n",
            "line\n\n",
            "line\n ",
        )
        for body in bodies:
            with mock.patch.object(email_mirror, "_rust_mirrored_assembly", None):
                expected = email_mirror._finish_mirrored_body(body)
            self.assertEqual(
                backend.finish_prepared_mirrored_body(body, "(No email body)"), expected
            )
            self.assertEqual(email_mirror._finish_mirrored_body(body), expected)
        headers = (None, "", "نام🙂", "test\r\n", "a\udfff")
        for sender, email_subject in itertools.product(headers, repeat=2):
            with mock.patch.object(email_mirror, "_rust_mirrored_assembly", None):
                expected = email_mirror._format_mirrored_headers(sender, email_subject)
            self.assertEqual(
                backend.format_prepared_mirrored_headers(sender, email_subject), expected
            )
            self.assertEqual(email_mirror._format_mirrored_headers(sender, email_subject), expected)

        class CustomText(str):
            __slots__ = ()

            @override
            def rstrip(self, chars: str | None = None, /) -> str:
                return "kept"

            @override
            def __format__(self, format_spec: str) -> str:
                return "custom"

        special = CustomText(" \n")
        self.assertIsNone(backend.finish_prepared_mirrored_body(special, "(No email body)"))
        self.assertIsNone(backend.format_prepared_mirrored_headers(None, special))
        self.assertEqual(email_mirror._finish_mirrored_body(special), special)
        self.assertEqual(
            email_mirror._format_mirrored_headers(None, special), "**Subject:** custom\n\n"
        )
