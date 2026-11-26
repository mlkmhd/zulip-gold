from unittest import TestCase
from unittest.mock import Mock, patch

from zerver.views import drafts


class DraftListEnvelopeRustTest(TestCase):
    def test_count_callback_is_called_once_and_reused_as_returned(self) -> None:
        query = Mock()
        query.count.return_value = 99
        rows = [{"id": 4}, {"id": 2}]
        actual = drafts._draft_list_envelope(query, rows)
        query.count.assert_called_once_with()
        self.assertEqual(list(actual), ["count", "drafts"])
        self.assertEqual(actual["count"], 99)
        self.assertIs(actual["drafts"], rows)

    def test_native_is_used_for_the_prepared_envelope(self) -> None:
        render = drafts._build_prepared_draft_list_envelope
        if render is None:
            self.skipTest("requires current native draft response envelope")
        query = Mock()
        query.count.return_value = 0
        with patch.object(drafts, "_build_prepared_draft_list_envelope", wraps=render) as native:
            self.assertEqual(drafts._draft_list_envelope(query, []), {"count": 0, "drafts": []})
        native.assert_called_once_with([], query.count)
