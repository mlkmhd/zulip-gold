from datetime import datetime, timezone
from unittest.mock import patch

from django.test import TestCase

from zerver.actions import saved_snippets
from zerver.lib.event_types import SavedSnippetsAddEvent, SavedSnippetsUpdateEvent
from zerver.models import SavedSnippet


class SavedSnippetEventsRustTest(TestCase):
    def test_saved_snippet_event_models_keep_the_existing_payloads(self) -> None:
        native = saved_snippets._build_prepared_saved_snippet_event
        if native is None:
            self.skipTest("Native saved-snippet event assembler is unavailable")

        snippet = SavedSnippet(
            id=2**80,
            title="یادداشت",
            content="مثال 🧩",
            date_created=datetime(1969, 12, 31, 23, 59, 59, tzinfo=timezone.utc),
        )

        def render() -> list[dict[str, object]]:
            return [
                saved_snippets._saved_snippet_change_event(
                    snippet, SavedSnippetsAddEvent
                ).model_dump(),
                saved_snippets._saved_snippet_change_event(
                    snippet, SavedSnippetsUpdateEvent
                ).model_dump(),
                saved_snippets._saved_snippet_removal_event(snippet.id).model_dump(),
            ]

        with patch.object(saved_snippets, "_build_prepared_saved_snippet_event", None):
            expected = render()
        with patch.object(
            saved_snippets, "_build_prepared_saved_snippet_event", wraps=native
        ) as build:
            self.assertEqual(render(), expected)
        self.assertEqual([call.args[1] for call in build.call_args_list], [False, False, True])
