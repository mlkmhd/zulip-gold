from unittest.mock import patch

from zerver.lib.test_classes import ZulipTestCase
from zerver.models import Draft
from zerver.views import drafts


class DraftCreateResultRustTest(ZulipTestCase):
    def test_preserves_response_id_sequence(self) -> None:
        native = drafts._build_prepared_draft_create_result
        if native is None:
            self.skipTest("Native draft creation result is unavailable")

        created = [Draft(id=2**60), Draft(id=3), Draft(id=2**60)]
        with patch.object(drafts, "_build_prepared_draft_create_result", wraps=native) as build:
            self.assertEqual(drafts._draft_create_result(created), {"ids": [2**60, 3, 2**60]})
            self.assertEqual(drafts._draft_create_result([]), {"ids": []})
            self.assertEqual(build.call_count, 2)
