from unittest.mock import patch

from django.test import TestCase

from zerver.views import saved_snippets


class SavedSnippetCreateResultRustTest(TestCase):
    def test_saved_id_is_passed_without_narrowing(self) -> None:
        native = saved_snippets._build_prepared_saved_snippet_create_result
        if native is None:
            self.skipTest("Native saved-snippet creation result is unavailable")

        for snippet_id in (7, 2**63 - 1, 2**85):
            with (
                self.subTest(snippet_id=snippet_id),
                patch.object(
                    saved_snippets, "_build_prepared_saved_snippet_create_result", wraps=native
                ) as build,
            ):
                result = saved_snippets._saved_snippet_create_result(snippet_id)
                self.assertEqual(result, {"saved_snippet_id": snippet_id})
                self.assertIs(result["saved_snippet_id"], snippet_id)
                build.assert_called_once_with(snippet_id)
