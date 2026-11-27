from itertools import product
from unittest.mock import patch

from django.test import SimpleTestCase

from zerver.lib import avatar


class AvatarSourceFormatRustTest(SimpleTestCase):
    def test_native_prepared_avatar_sources_keep_unicode_and_size(self) -> None:
        backend = avatar._rust_avatar_source_format
        if backend is None:
            self.skipTest("Rust prepared avatar source formatting unavailable")
        for path, medium, size in product(
            ("", "images/static_avatars/emailgateway", "آ\ud800س🙂"),
            (False, True),
            (-10, 500, 1 << 80),
        ):
            with patch.object(avatar, "_rust_avatar_source_format", None):
                file_reference = avatar._static_avatar_file(path, medium)
                url_reference = avatar._format_hash_gravatar(path, medium, size)
            self.assertEqual(
                backend.format_prepared_static_avatar_file(path, medium), file_reference
            )
            self.assertEqual(
                backend.format_prepared_gravatar_url(path, medium, size), url_reference
            )
            self.assertEqual(avatar._static_avatar_file(path, medium), file_reference)
            self.assertEqual(avatar._format_hash_gravatar(path, medium, size), url_reference)
