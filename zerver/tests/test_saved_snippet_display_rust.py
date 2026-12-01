import json
import os
from datetime import datetime, timezone
from importlib import import_module
from unittest import TestCase
from unittest.mock import patch

from django.test import RequestFactory
from typing_extensions import override

from zerver.actions import saved_snippets as actions
from zerver.lib.native_backend import supports_default_rust_backend
from zerver.lib.test_classes import ZulipTestCase
from zerver.lib.test_helpers import stub_event_queue_user_events
from zerver.models import SavedSnippet, UserProfile
from zerver.tornado.django_api import EventQueueData
from zerver.views.saved_snippets import get_saved_snippets


class SavedSnippetDisplayRustTest(TestCase):
    def test_prepared_projection(self) -> None:
        try:
            mod = import_module("_zulip_backend")
            render_all = mod.render_saved_snippet_display_rows
        except (ImportError, AttributeError):
            self.skipTest("Rust saved snippet projection is not available")

        title = "synthetic"
        content = "متن\0😀\ud800"
        huge_id = 2**90
        parts = (huge_id, title, content, -1)
        row = render_all([parts])[0]
        keys = ["id", "title", "content", "date_created"]
        self.assertEqual(list(row), keys)
        self.assertEqual(list(row.values()), list(parts))
        for value, original in zip(row.values(), parts, strict=True):
            self.assertIs(value, original)
        batch = render_all([parts, parts])
        self.assertEqual(batch, [row, row])
        self.assertIsNot(batch[0], batch[1])
        self.assertEqual(render_all([]), [])

        class Derived(str):
            __slots__ = ()

        for invalid in (
            list(parts),
            (True, title, content, -1),
            (1, Derived(title), content, -1),
            (1, title, b"plain", -1),
            (1, title, content, 0.0),
            parts[:3],
            (*parts, 5),
        ):
            self.assertIsNone(render_all([invalid]))
            self.assertIsNone(render_all([parts, invalid]))
        self.assertIsNone(render_all((parts,)))

    @override
    def setUp(self) -> None:
        self.request = RequestFactory().get("/api/v1/saved_snippets")
        self.user = UserProfile()
        self.rows = [
            SavedSnippet(
                id=row_id,
                title=title,
                content="چند خط\nliteral 😀",
                date_created=datetime(1969, 12, 31, 23, 59, 58, 500000, tzinfo=timezone.utc),
            )
            for row_id, title in [(59, "مطلب"), (12, "")]
        ]
        self.expected = [row.to_api_dict() for row in self.rows]

    def test_both_read_entry_points_use_the_same_projection(self) -> None:
        native = actions._render_saved_snippet_display_rows
        enabled = os.environ.get("ZULIP_RUST_SAVED_SNIPPET_DISPLAY") == "1" or (
            supports_default_rust_backend()
            and getattr(actions._rust_saved_snippet_display, "SAVED_SNIPPET_DISPLAY_API", None) == 1
        )
        self.assertEqual(callable(native), enabled)
        with (
            patch.object(SavedSnippet.objects, "filter", return_value=self.rows) as query,
            patch.object(actions, "_render_saved_snippet_display_rows", wraps=native) as dispatch,
        ):
            self.assertEqual(actions.do_get_saved_snippets(self.user), self.expected)
            response = get_saved_snippets(self.request, self.user)
            if actions._render_prepared_saved_snippet_get_rows is not None:
                self.assertEqual(dispatch.call_count, 2)
                for invocation in dispatch.call_args_list:
                    self.assertEqual(
                        invocation.args,
                        ([(row.id, row.title, row.content, -1) for row in self.rows],),
                    )
            else:
                dispatch.assert_not_called()
        self.assertEqual(response.status_code, 200)
        self.assertEqual(json.loads(response.content)["saved_snippets"], self.expected)
        self.assertEqual(query.call_count, 2)
        for args, kwargs in query.call_args_list:
            self.assertEqual(args, ())
            self.assertEqual(kwargs, {"user_profile": self.user})

    def test_old_extension_uses_the_model_projection(self) -> None:
        with (
            patch.object(SavedSnippet.objects, "filter", return_value=iter(self.rows)),
            patch.object(actions, "_render_prepared_saved_snippet_get_rows", None),
            patch.object(actions, "_render_saved_snippet_display_rows") as renderer,
        ):
            self.assertEqual(actions.do_get_saved_snippets(self.user), self.expected)
        renderer.assert_not_called()

    def test_real_get_exact_order_when_the_scalar_renderer_declines(self) -> None:
        if actions._render_prepared_saved_snippet_get_rows is None:
            self.skipTest("Native saved-snippet list projection is unavailable")
        for result in (None, (), [], [0, 0]):
            with (
                patch.object(SavedSnippet.objects, "filter", return_value=iter(self.rows)),
                patch.object(
                    actions, "_render_saved_snippet_display_rows", return_value=result
                ) as native,
            ):
                response = get_saved_snippets(self.request, self.user)
                native.assert_called_once_with(
                    [(row.id, row.title, row.content, -1) for row in self.rows]
                )
            actual = json.loads(response.content)["saved_snippets"]
            self.assertEqual(actual, self.expected)
            self.assertEqual([list(row) for row in actual], [list(row) for row in self.expected])

    def test_noncanonical_rows_keep_original_methods(self) -> None:
        class Noncanonical:
            def to_api_dict(self) -> dict[str, str]:
                return {"custom": "unchanged"}

        with (
            patch.object(SavedSnippet.objects, "filter", return_value=[Noncanonical()]),
            patch.object(actions, "_render_saved_snippet_display_rows") as native,
        ):
            response = get_saved_snippets(self.request, self.user)
        native.assert_not_called()
        self.assertEqual(json.loads(response.content)["saved_snippets"], [{"custom": "unchanged"}])


class SavedSnippetNativeGetIsolationTest(ZulipTestCase):
    def test_projected_rows_keep_api_and_initial_state_parity(self) -> None:
        from zerver.lib.events import fetch_initial_state_data

        user = self.example_user("hamlet")
        other = self.example_user("cordelia")
        date = datetime(1969, 12, 31, 23, 59, 59, 500000, tzinfo=timezone.utc)
        own = SavedSnippet.objects.create(
            realm=user.realm, user_profile=user, title="نمونه", content="**متن**", date_created=date
        )
        SavedSnippet.objects.create(
            realm=other.realm, user_profile=other, title="Different owner", content="Other"
        )
        native = actions._render_projected_saved_snippet_rows
        target = "/api/v1/saved_snippets"
        with patch.object(actions, "_render_projected_saved_snippet_rows", None):
            reference = self.api_get(user, target)

        if native is None:
            self.assertEqual(
                self.assert_json_success(reference)["saved_snippets"], [own.to_api_dict()]
            )
            return

        with patch.object(actions, "_render_projected_saved_snippet_rows", wraps=native) as witness:
            actual = self.api_get(user, target)
            initial = fetch_initial_state_data(
                user, realm=user.realm, event_types=["saved_snippets"]
            )
        self.assertEqual(actual.content, reference.content)
        self.assertEqual(initial["saved_snippets"], [own.to_api_dict()])
        self.assertEqual(initial["saved_snippets"][0]["date_created"], 0)
        self.assertEqual(witness.call_count, 2)
        for invocation in witness.call_args_list:
            values = invocation.args[0]
            self.assertEqual(values._fields, ("id", "title", "content", "date_created"))
            self.assertEqual(list(values), [(own.id, own.title, own.content, date)])

    @patch.object(actions, "_render_projected_saved_snippet_rows", None)
    def test_register_renders_same_saved_snippet_rows_before_event_replay(self) -> None:
        render = actions._render_saved_snippet_display_rows
        if not callable(render):
            self.skipTest("Native saved-snippet rendering is unavailable")
        owner = self.example_user("hamlet")
        other = self.example_user("cordelia")
        date = datetime(2026, 1, 1, tzinfo=timezone.utc)
        SavedSnippet.objects.create(
            realm=other.realm, user_profile=other, title="different owner", content="no"
        )
        own = SavedSnippet.objects.create(
            realm=owner.realm,
            user_profile=owner,
            title="یادداشت",
            content="عادی 🧩",
            date_created=date,
        )
        queue = EventQueueData(queue_id="15:11", idle_queue_timeout_secs=600)
        with (
            stub_event_queue_user_events(queue, []),
            patch.object(actions, "_render_saved_snippet_display_rows", wraps=render) as native,
        ):
            result = self.api_post(
                owner,
                "/api/v1/register",
                {"fetch_event_types": json.dumps(["saved_snippets"])},
            )
        self.assertEqual(self.assert_json_success(result)["saved_snippets"], [own.to_api_dict()])
        native.assert_called_once_with([(own.id, own.title, own.content, int(date.timestamp()))])

    @patch.object(actions, "_render_projected_saved_snippet_rows", None)
    def test_matching_wheel_renders_only_the_current_users_snippets(self) -> None:
        if not supports_default_rust_backend() or os.environ.get(
            "ZULIP_RUST_SAVED_SNIPPET_DISPLAY"
        ):
            self.skipTest("No-flag startup is tested on Ubuntu 24.04 x86-64")
        backend = actions._rust_saved_snippet_display
        if getattr(backend, "SAVED_SNIPPET_DISPLAY_API", None) != 1:
            self.skipTest("Wheel predates the default saved-snippet contract")
        reader = self.example_user("hamlet")
        other = self.example_user("cordelia")
        own = SavedSnippet.objects.create(
            realm=reader.realm, user_profile=reader, title="نمونه", content="Own content"
        )
        SavedSnippet.objects.create(
            realm=other.realm, user_profile=other, title="Other", content="Other content"
        )
        native = actions._render_saved_snippet_display_rows
        assert native is not None
        self.login_user(reader)
        with patch.object(actions, "_render_saved_snippet_display_rows", wraps=native) as renderer:
            basic = self.api_get(reader, "/api/v1/saved_snippets")
            web = self.client_get("/json/saved_snippets")
        self.assertEqual(self.assert_json_success(basic)["saved_snippets"], [own.to_api_dict()])
        self.assertEqual(self.assert_json_success(web)["saved_snippets"], [own.to_api_dict()])
        self.assertEqual(renderer.call_count, 2)
        for invocation in renderer.call_args_list:
            self.assertEqual([row[0] for row in invocation.args[0]], [own.id])
