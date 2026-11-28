from unittest import SkipTest, mock

from zerver.lib import email_mirror
from zerver.lib.test_classes import ZulipTestCase
from zerver.models.constants import MAX_TOPIC_NAME_LENGTH


class MirroredSubjectRustTest(ZulipTestCase):
    def test_reference_matches_scalar_ranges_and_email_subject_boundaries(self) -> None:
        backend = email_mirror._rust_mirrored_subject
        if backend is None:
            raise SkipTest("Rust mirrored email subject preparation unavailable")
        email_subject_function = "prepare_mirrored_subject"
        prepare = getattr(backend, email_subject_function)
        witness = mock.Mock(wraps=prepare)
        values = (
            "",
            "\x00\x1f\x7f\x9f\ud800\udfff\ufdd0\U0010ffff",
            "عنوان\x00 فارسی\u200c🙂\ufdd1\ud83d\ude42",
            "ی" * (MAX_TOPIC_NAME_LENGTH - 1) + "\x00🙂",
            "ی" * MAX_TOPIC_NAME_LENGTH + "\u200d",
            "\ufdef\u2028\ufeff\U0010fffe",
        )

        for empty_only in (False, True):
            for chunk in (
                *values,
                *(
                    "".join(map(chr, range(start, min(start + 32768, 0x110000))))
                    for start in range(0, 0x110000, 32768)
                ),
            ):
                with mock.patch.object(email_mirror, "_rust_mirrored_subject", None):
                    expected = email_mirror._prepare_stripped_mirrored_subject(chunk, empty_only)
                with mock.patch.object(backend, email_subject_function, witness):
                    result = email_mirror._prepare_stripped_mirrored_subject(chunk, empty_only)
                self.assertEqual(result, expected)
                witness.assert_called_with(chunk, empty_only, MAX_TOPIC_NAME_LENGTH)
