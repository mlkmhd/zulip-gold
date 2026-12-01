import os
import re
from base64 import b64encode
from contextlib import ExitStack, nullcontext
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch
from urllib.parse import urlsplit

import orjson
from django.conf import settings
from django.contrib.sessions.backends.db import SessionStore
from django.core.exceptions import ValidationError
from django.test import LiveServerTestCase
from typing_extensions import override

from zerver.lib.test_classes import ZulipTestCase, ZulipTransactionTestCase
from zerver.lib.test_rust_http import request_test_http, rust_http_service
from zerver.models import RealmAuditLog, RealmFilter
from zerver.models import linkifiers as linkifier_model
from zerver.models.linkifiers import flush_linkifiers, url_template_validator
from zerver.models.realm_audit_logs import AuditLogEventType
from zerver.models.realms import get_realm


class RealmFilterTest(ZulipTestCase):
    @override
    def setUp(self) -> None:
        super().setUp()
        iago = self.example_user("iago")
        RealmFilter.objects.filter(realm=iago.realm).delete()

    def test_list(self) -> None:
        self.login("iago")
        data = {
            "pattern": "#(?P<id>[123])",
            "url_template": "https://realm.com/my_realm_filter/{id}",
        }
        result = self.client_post("/json/realm/filters", info=data)
        self.assert_json_success(result)

        result = self.client_get("/json/realm/linkifiers")
        linkifiers = self.assert_json_success(result)["linkifiers"]
        self.assert_length(linkifiers, 1)
        self.assertEqual(linkifiers[0]["pattern"], "#(?P<id>[123])")
        self.assertEqual(linkifiers[0]["url_template"], "https://realm.com/my_realm_filter/{id}")

    def test_native_linkifier_list_preserves_order_and_optional_values(self) -> None:
        native = linkifier_model._render_projected_realm_linkifier_rows
        if not callable(native):
            self.skipTest("Rust realm linkifier renderer is unavailable")
        user = self.example_user("iago")
        self.login_user(user)
        later = RealmFilter.objects.create(
            realm=user.realm,
            order=20,
            pattern="ZUL-(?P<id>[0-9]+)",
            url_template="https://issues.example.test/{id}",
            example_input="ZUL-5",
            reverse_template="ZUL-{id}",
            alternative_url_templates=["https://archive.example.test/{id}"],
        )
        earlier = RealmFilter.objects.create(
            realm=user.realm,
            order=10,
            pattern="BUG-(?P<id>[0-9]+)",
            url_template="https://bugs.example.test/{id}",
        )
        with (
            patch.object(linkifier_model, "_render_prepared_realm_linkifier_rows", None),
            patch.object(linkifier_model, "_render_projected_realm_linkifier_rows", None),
        ):
            expected = self.assert_json_success(self.client_get("/json/realm/linkifiers"))[
                "linkifiers"
            ]
        flush_linkifiers(instance=earlier)
        with patch.object(
            linkifier_model, "_render_projected_realm_linkifier_rows", wraps=native
        ) as render:
            actual = self.assert_json_success(self.client_get("/json/realm/linkifiers"))[
                "linkifiers"
            ]
            render.assert_called_once()
            self.assertEqual(
                tuple(render.call_args.args[0].query.values_select),
                (
                    "pattern",
                    "url_template",
                    "id",
                    "example_input",
                    "reverse_template",
                    "alternative_url_templates",
                ),
            )
        self.assertEqual(orjson.dumps(actual), orjson.dumps(expected))
        self.assertEqual([row["id"] for row in actual], [earlier.id, later.id])
        self.assertIsNone(actual[0]["reverse_template"])
        self.assertEqual(actual[0]["alternative_url_templates"], [])
        self.assertEqual(actual[1]["example_input"], "ZUL-5")
        self.assertEqual(
            actual[1]["alternative_url_templates"], ["https://archive.example.test/{id}"]
        )

    def test_create(self) -> None:
        self.login("iago")
        data = {"pattern": "", "url_template": "https://realm.com/my_realm_filter/{id}"}
        result = self.client_post("/json/realm/filters", info=data)
        self.assert_json_error(result, "This field cannot be blank.")

        data["pattern"] = "(foo"
        result = self.client_post("/json/realm/filters", info=data)
        self.assert_json_error(result, "Bad regular expression: missing ): (foo")

        data["pattern"] = r"ZUL-(?P<id>\d????)"
        result = self.client_post("/json/realm/filters", info=data)
        self.assert_json_error(result, "Bad regular expression: bad repetition operator: ????")

        data["pattern"] = r"ZUL-(?P<id>\d+)"
        data["url_template"] = "$fgfg"
        result = self.client_post("/json/realm/filters", info=data)
        self.assert_json_error(
            result, "Group 'id' in linkifier pattern is not present in URL template."
        )

        data["pattern"] = r"ZUL-(?P<id>\d+)"
        data["url_template"] = "https://realm.com/my_realm_filter/"
        result = self.client_post("/json/realm/filters", info=data)
        self.assert_json_error(
            result, "Group 'id' in linkifier pattern is not present in URL template."
        )

        data["pattern"] = r"ZUL-(?P<id>\d+)"
        data["url_template"] = "https://realm.com/my_realm_filter/{id}"
        data["example_input"] = "no match"
        data["reverse_template"] = "ZUL-{id}"
        result = self.client_post("/json/realm/filters", info=data)
        self.assert_json_error(result, "Example input does not match the linkifier pattern.")

        data = {
            "pattern": r"ZUL-(?P<id>\d+)",
            "url_template": "https://realm.com/my_realm_filter/{id}",
            "reverse_template": "ZUL-{id}",
        }
        result = self.client_post("/json/realm/filters", info=data)
        self.assert_json_error(
            result, "Example text is required when auto-conversion field is set."
        )

        data = {
            "pattern": r"ZUL-(?P<id>\d+)",
            "url_template": "https://realm.com/my_realm_filter/{id}",
            "example_input": "ZUL-15",
            "reverse_template": "ZUL-{id}-x",
        }
        result = self.client_post("/json/realm/filters", info=data)
        self.assert_json_error(result, "Example text does not match auto-conversion field.")

        # Example input does not contain the optional group.
        data = {
            "pattern": r"(?P<prefix>[a-z]+-)?ZUL-(?P<id>\d+)",
            "url_template": "https://realm.com/my_realm_filter/{prefix}ZUL-{id}",
            "example_input": "ZUL-15",
            "reverse_template": "{prefix}ZUL-{id}",
        }
        result = self.client_post("/json/realm/filters", info=data)
        self.assert_json_success(result)
        self.assertIsNotNone(re.match(data["pattern"], "ZUL-15"))

        # Similar pattern, but with the optional group present in the example.
        data = {
            "pattern": r"(?P<prefix>[a-z]+-)?ZUL-NEW-(?P<id>\d+)",
            "url_template": "https://realm.com/my_realm_filter/{prefix}ZUL-NEW-{id}",
            "example_input": "abc-ZUL-NEW-15",
            "reverse_template": "{prefix}ZUL-NEW-{id}",
        }
        result = self.client_post("/json/realm/filters", info=data)
        self.assert_json_success(result)
        self.assertIsNotNone(re.match(data["pattern"], "abc-ZUL-NEW-15"))

        data = {
            "pattern": r"ZUL-(?P<id>\d+)",
            "url_template": "https://realm.com/my_realm_filter/{id}",
            "example_input": "ZUL-15",
            "reverse_template": "ZUL-{id",
        }
        result = self.client_post("/json/realm/filters", info=data)
        self.assert_json_error(result, "Invalid auto-conversion field: missing '}' character.")

        data["reverse_template"] = "ZUL-{}"
        result = self.client_post("/json/realm/filters", info=data)
        self.assert_json_error(result, "Invalid auto-conversion field: empty field name.")

        data["reverse_template"] = "ZUL-{other}"
        result = self.client_post("/json/realm/filters", info=data)
        self.assert_json_error(
            result, "Group 'other' in auto-conversion field is not present in linkifier pattern."
        )

        data = {
            "pattern": r"ZUL-(?P<id>\d+)",
            "url_template": "https://realm.com/my_realm_filter/#hashtag/{id}",
            "example_input": "ZUL-15",
            "reverse_template": "ZUL-{id}",
        }
        result = self.client_post("/json/realm/filters", info=data)
        self.assert_json_success(result)
        self.assertIsNotNone(re.match(data["pattern"], "ZUL-15"))

        data = {
            "pattern": r"ZUL-NEW-(?P<id>\d+)",
            "url_template": "https://realm.com/my_realm_filter/#hashtag/{id}",
            "example_input": "ZUL-NEW-42",
            "reverse_template": "ZUL-NEW-{id}",
        }
        result = self.client_post("/json/realm/filters", info=data)
        self.assert_json_success(result)
        self.assertIsNotNone(re.match(data["pattern"], "ZUL-NEW-42"))

        data = {
            "pattern": r"ZUL-\{(?P<id>\d+)\}",
            "url_template": "https://realm.com/my_realm_filter/#hashtag/{id}",
            "example_input": "ZUL-{15}",
            "reverse_template": "ZUL-{{{id}}}",
        }
        result = self.client_post("/json/realm/filters", info=data)
        self.assert_json_success(result)
        self.assertIsNotNone(re.match(data["pattern"], "ZUL-{15}"))

        data = {
            "pattern": "ZUL-15",
            "url_template": "https://realm.com/example_url",
            "example_input": "ZUL-15",
            "reverse_template": "ZUL-15",
        }
        result = self.client_post("/json/realm/filters", info=data)
        self.assert_json_success(result)
        data.pop("example_input")
        data.pop("reverse_template")

        data["pattern"] = r"ZUL2-(?P<id>\d+)"
        data["url_template"] = "https://realm.com/my_realm_filter/?value={id}"
        result = self.client_post("/json/realm/filters", info=data)
        self.assert_json_success(result)
        self.assertIsNotNone(re.match(data["pattern"], "ZUL2-15"))

        data["pattern"] = r"_code=(?P<id>[0-9a-zA-Z]+)"
        data["url_template"] = "https://example.com/product/{id}/details"
        result = self.client_post("/json/realm/filters", info=data)
        self.assert_json_success(result)
        self.assertIsNotNone(re.match(data["pattern"], "_code=123abcdZ"))

        data["pattern"] = r"PR (?P<id>[0-9]+)"
        data["url_template"] = (
            "https://example.com/~user/web#view_type=type&model=model&action=12345&id={id}"
        )
        result = self.client_post("/json/realm/filters", info=data)
        self.assert_json_success(result)
        self.assertIsNotNone(re.match(data["pattern"], "PR 123"))

        data["pattern"] = r"lp/(?P<id>[0-9]+)"
        data["url_template"] = "https://realm.com/my_realm_filter/?value={id}&sort=reverse"
        result = self.client_post("/json/realm/filters", info=data)
        self.assert_json_success(result)
        self.assertIsNotNone(re.match(data["pattern"], "lp/123"))

        data["pattern"] = r"lp:(?P<id>[0-9]+)"
        data["url_template"] = "https://realm.com/my_realm_filter/?sort=reverse&value={id}"
        result = self.client_post("/json/realm/filters", info=data)
        self.assert_json_success(result)
        self.assertIsNotNone(re.match(data["pattern"], "lp:123"))

        data["pattern"] = r"!(?P<id>[0-9]+)"
        data["url_template"] = "https://realm.com/index.pl?Action=AgentTicketZoom;TicketNumber={id}"
        result = self.client_post("/json/realm/filters", info=data)
        self.assert_json_success(result)
        self.assertIsNotNone(re.match(data["pattern"], "!123"))

        # This block of tests is for mismatches between field sets
        data["pattern"] = r"ZUL-(?P<id>\d+)"
        data["url_template"] = r"https://realm.com/my_realm_filter/{hello}"
        result = self.client_post("/json/realm/filters", info=data)
        self.assert_json_error(
            result, "Group 'hello' in URL template is not present in linkifier pattern."
        )

        data["pattern"] = r"ZUL-(?P<id>\d+)-(?P<hello>\d+)"
        data["url_template"] = r"https://realm.com/my_realm_filter/{hello}"
        result = self.client_post("/json/realm/filters", info=data)
        self.assert_json_error(
            result, "Group 'id' in linkifier pattern is not present in URL template."
        )

        data["pattern"] = r"ZULZ-(?P<hello>\d+)-(?P<world>\d+)"
        data["url_template"] = r"https://realm.com/my_realm_filter/{hello}/{world}"
        result = self.client_post("/json/realm/filters", info=data)
        self.assert_json_success(result)

        data["pattern"] = r"ZUL-(?P<id>\d+)-(?P<hello>\d+)-(?P<world>\d+)"
        data["url_template"] = r"https://realm.com/my_realm_filter/{hello}"
        result = self.client_post("/json/realm/filters", info=data)
        self.assert_json_error(
            result, "Group 'id' in linkifier pattern is not present in URL template."
        )

        data["pattern"] = r"ZUL-URL-(?P<id>\d+)"
        data["url_template"] = "https://example.com/%ba/{id}"
        result = self.client_post("/json/realm/filters", info=data)
        self.assert_json_success(result)

        data["pattern"] = r"(?P<org>[a-zA-Z0-9_-]+)/(?P<repo>[a-zA-Z0-9_-]+)#(?P<id>[0-9]+)"
        data["url_template"] = "https://github.com/{org}/{repo}/issue/{id}"
        result = self.client_post("/json/realm/filters", info=data)
        self.assert_json_success(result)
        self.assertIsNotNone(re.match(data["pattern"], "zulip/zulip#123"))

        data["pattern"] = (
            r"FOO_(?P<id>[a-f]{5});(?P<zone>[a-f]);(?P<domain>[a-z]+);(?P<location>[a-z]+);(?P<name>[a-z]{2,8});(?P<chapter>[0-9]{2,3});(?P<fragment>[a-z]{2,8})"
        )
        data["url_template"] = (
            "https://zone_{zone}{.domain}.net/ticket{/location}{/id}{?name,chapter}{#fragment:5}"
        )
        result = self.client_post("/json/realm/filters", info=data)
        self.assert_json_success(result)

    def test_not_realm_admin(self) -> None:
        self.login("hamlet")
        result = self.client_post("/json/realm/filters")
        self.assert_json_error(result, "Must be an organization administrator")
        result = self.client_delete("/json/realm/filters/15")
        self.assert_json_error(result, "Must be an organization administrator")

    def test_delete(self) -> None:
        self.login("iago")
        data = {
            "pattern": "#(?P<id>[123])",
            "url_template": "https://realm.com/my_realm_filter/{id}",
        }
        result = self.client_post("/json/realm/filters", info=data)
        linkifier_id = self.assert_json_success(result)["id"]
        linkifiers_count = RealmFilter.objects.count()
        result = self.client_delete(f"/json/realm/filters/{linkifier_id + 1}")
        self.assert_json_error(result, "Linkifier not found.")

        result = self.client_delete(f"/json/realm/filters/{linkifier_id}")
        self.assert_json_success(result)
        self.assertEqual(RealmFilter.objects.count(), linkifiers_count - 1)

    def test_update(self) -> None:
        self.login("iago")
        data = {
            "pattern": "#(?P<id>[123])",
            "url_template": "https://realm.com/my_realm_filter/{id}",
        }
        result = self.client_post("/json/realm/filters", info=data)
        linkifier_id = self.assert_json_success(result)["id"]
        data = {
            "pattern": "#(?P<id>[0-9]+)",
            "url_template": "https://realm.com/my_realm_filter/issues/{id}",
            "example_input": "#1234",
            "reverse_template": "#{id}",
        }
        result = self.client_patch(f"/json/realm/filters/{linkifier_id}", info=data)
        self.assert_json_success(result)
        self.assertIsNotNone(re.match(data["pattern"], "#1234"))

        # Verify that the linkifier is updated accordingly.
        result = self.client_get("/json/realm/linkifiers")
        linkifier = self.assert_json_success(result)["linkifiers"]
        self.assert_length(linkifier, 1)
        self.assertEqual(linkifier[0]["pattern"], "#(?P<id>[0-9]+)")
        self.assertEqual(
            linkifier[0]["url_template"], "https://realm.com/my_realm_filter/issues/{id}"
        )
        self.assertEqual(linkifier[0]["example_input"], "#1234")

        # Resetting example_input should not work when reverse_template is set.
        data["example_input"] = ""
        result = self.client_patch(f"/json/realm/filters/{linkifier_id}", info=data)
        self.assert_json_error(
            result, "Example text is required when auto-conversion field is set."
        )
        data.pop("example_input")

        # Resetting reverse_template should work.
        data["reverse_template"] = ""
        result = self.client_patch(f"/json/realm/filters/{linkifier_id}", info=data)
        self.assert_json_success(result)
        data.pop("reverse_template")

        result = self.client_get("/json/realm/linkifiers")
        linkifier = self.assert_json_success(result)["linkifiers"]
        self.assert_length(linkifier, 1)
        self.assertIsNone(linkifier[0]["reverse_template"])
        self.assertIsNotNone(linkifier[0]["example_input"])

        # Resetting example_input should work once reverse_template has been unset.
        data["example_input"] = ""
        result = self.client_patch(f"/json/realm/filters/{linkifier_id}", info=data)
        self.assert_json_success(result)
        data.pop("example_input")

        result = self.client_get("/json/realm/linkifiers")
        linkifier = self.assert_json_success(result)["linkifiers"]
        self.assert_length(linkifier, 1)
        self.assertIsNone(linkifier[0]["reverse_template"])
        self.assertIsNone(linkifier[0]["example_input"])

        data = {
            "pattern": r"ZUL-(?P<id>\d????)",
            "url_template": "https://realm.com/my_realm_filter/{id}",
        }
        result = self.client_patch(f"/json/realm/filters/{linkifier_id}", info=data)
        self.assert_json_error(result, "Bad regular expression: bad repetition operator: ????")

        data["pattern"] = r"ZUL-(?P<id>\d+)"
        data["url_template"] = "$fgfg"
        result = self.client_patch(f"/json/realm/filters/{linkifier_id}", info=data)
        self.assert_json_error(
            result, "Group 'id' in linkifier pattern is not present in URL template."
        )

        data["pattern"] = r"#(?P<id>[123])"
        data["url_template"] = "https://realm.com/my_realm_filter/{id}"
        result = self.client_patch(f"/json/realm/filters/{linkifier_id + 1}", info=data)
        self.assert_json_error(result, "Linkifier not found.")

        data["pattern"] = r"#(?P<id>[123])"
        data["url_template"] = "{id"
        result = self.client_patch(f"/json/realm/filters/{linkifier_id}", info=data)
        self.assert_json_error(result, "Invalid URL template.")

    def test_alternative_url_templates(self) -> None:
        self.login("iago")

        # Create a linkifier with alternative URL templates.
        data = {
            "pattern": r"#(?P<id>[0-9]+)",
            "url_template": "https://github.com/zulip/zulip/issues/{id}",
            "alternative_url_templates": orjson.dumps(
                ["https://github.com/zulip/zulip/pull/{id}"]
            ).decode(),
        }
        result = self.client_post("/json/realm/filters", info=data)
        linkifier_id = self.assert_json_success(result)["id"]

        # Verify the alternative URL templates are returned.
        result = self.client_get("/json/realm/linkifiers")
        linkifiers = self.assert_json_success(result)["linkifiers"]
        self.assert_length(linkifiers, 1)
        self.assertEqual(
            linkifiers[0]["alternative_url_templates"],
            ["https://github.com/zulip/zulip/pull/{id}"],
        )

        # Update to add more alternative URL templates.
        data = {
            "pattern": r"#(?P<id>[0-9]+)",
            "url_template": "https://github.com/zulip/zulip/issues/{id}",
            "alternative_url_templates": orjson.dumps(
                [
                    "https://github.com/zulip/zulip/pull/{id}",
                    "https://github.com/zulip/zulip/discussions/{id}",
                ]
            ).decode(),
        }
        result = self.client_patch(f"/json/realm/filters/{linkifier_id}", info=data)
        self.assert_json_success(result)

        result = self.client_get("/json/realm/linkifiers")
        linkifiers = self.assert_json_success(result)["linkifiers"]
        self.assertEqual(
            linkifiers[0]["alternative_url_templates"],
            [
                "https://github.com/zulip/zulip/pull/{id}",
                "https://github.com/zulip/zulip/discussions/{id}",
            ],
        )

        # Update to clear alternative URL templates.
        data = {
            "pattern": r"#(?P<id>[0-9]+)",
            "url_template": "https://github.com/zulip/zulip/issues/{id}",
            "alternative_url_templates": orjson.dumps([]).decode(),
        }
        result = self.client_patch(f"/json/realm/filters/{linkifier_id}", info=data)
        self.assert_json_success(result)

        result = self.client_get("/json/realm/linkifiers")
        linkifiers = self.assert_json_success(result)["linkifiers"]
        self.assertEqual(linkifiers[0]["alternative_url_templates"], [])

        # Invalid RFC 6570 template should be rejected.
        data = {
            "pattern": r"#(?P<id>[0-9]+)",
            "url_template": "https://github.com/zulip/zulip/issues/{id}",
            "alternative_url_templates": orjson.dumps(["https://example.com/{foo"]).decode(),
        }
        result = self.client_post("/json/realm/filters", info=data)
        self.assert_json_error(result, "Invalid URL template.")

        # Variable not in pattern should be rejected.
        data["alternative_url_templates"] = orjson.dumps(["https://example.com/{other}"]).decode()
        result = self.client_post("/json/realm/filters", info=data)
        self.assert_json_error(
            result,
            "Group 'other' in alternative URL template is not present in linkifier pattern.",
        )

        # Missing pattern group in alternative template should be rejected.
        data["pattern"] = r"(?P<org>[a-z]+)#(?P<id>[0-9]+)"
        data["url_template"] = "https://github.com/{org}/issues/{id}"
        data["alternative_url_templates"] = orjson.dumps(
            ["https://github.com/zulip/pull/{id}"]
        ).decode()
        result = self.client_post("/json/realm/filters", info=data)
        self.assert_json_error(
            result,
            "Group 'org' in linkifier pattern is not present in alternative URL template.",
        )

        # Alternative matching the main URL template should be rejected.
        data["pattern"] = r"#(?P<id>[0-9]+)"
        data["url_template"] = "https://github.com/zulip/zulip/issues/{id}"
        data["alternative_url_templates"] = orjson.dumps(
            ["https://github.com/zulip/zulip/issues/{id}"]
        ).decode()
        result = self.client_post("/json/realm/filters", info=data)
        self.assert_json_error(
            result,
            "An alternative URL template cannot be the same as the URL template.",
        )

        # Duplicate alternative URL templates should be rejected.
        data["alternative_url_templates"] = orjson.dumps(
            [
                "https://github.com/zulip/zulip/pull/{id}",
                "https://github.com/zulip/zulip/pull/{id}",
            ]
        ).decode()
        result = self.client_post("/json/realm/filters", info=data)
        self.assert_json_error(
            result,
            "Alternative URL templates must be unique.",
        )

    def test_valid_urls(self) -> None:
        valid_urls = [
            "http://example.com/",
            "https://example.com/",
            "https://user:password@example.com/",
            "https://example.com/@user/thing",
            "https://example.com/!path",
            "https://example.com/foo.bar",
            "https://example.com/foo[bar]",
            "https://example.com/{foo}",
            "https://example.com/{foo}{bars}",
            "https://example.com/{foo}/and/{bar}",
            "https://example.com/?foo={foo}",
            "https://example.com/%ab",
            "https://example.com/%ba",
            "https://example.com/%21",
            "https://example.com/words%20with%20spaces",
            "https://example.com/back%20to%20{back}",
            "https://example.com/encoded%2fwith%2fletters",
            "https://example.com/encoded%2Fwith%2Fupper%2Fcase%2Fletters",
            "https://example.com/%%",
            "https://example.com/%%(",
            "https://example.com/%%()",
            "https://example.com/%%(foo",
            "https://example.com/%%(foo)",
            "https://example.com/%%(foo)s",
            "https://example.com{/foo,bar,baz}",
            "https://example.com/{?foo*}",
            "https://example.com/{+foo,bar}",
            "https://chat{.domain}.com/{#foo}",
            "https://zone_{zone}{.domain}.net/ticket{/location}{/id}{?name,chapter}{#fragment:5}",
            "$not_a_url$",
        ]
        for url in valid_urls:
            url_template_validator(url)

        # No need to test this extensively, because most of the invalid
        # cases should be handled and tested in the uri_template library
        # we used for validation.
        invalid_urls = [
            "https://example.com/{foo",
            "https://example.com/{{}",
            "https://example.com/{//foo}",
            "https://example.com/{bar++}",
        ]
        for url in invalid_urls:
            with self.assertRaises(ValidationError):
                url_template_validator(url)

    def test_reorder_linkifiers(self) -> None:
        iago = self.example_user("iago")
        self.login("iago")

        def assert_linkifier_audit_logs(expected_id_order: list[int]) -> None:
            """Check if the audit log created orders the linkifiers correctly"""
            extra_data = (
                RealmAuditLog.objects.filter(
                    acting_user=iago, event_type=AuditLogEventType.REALM_LINKIFIERS_REORDERED
                )
                .latest("event_time")
                .extra_data
            )
            audit_logged_ids = [
                linkifier_dict["id"] for linkifier_dict in extra_data["realm_linkifiers"]
            ]
            self.assertListEqual(expected_id_order, audit_logged_ids)

        def assert_linkifier_order(expected_id_order: list[int]) -> None:
            """Verify that the realm audit log created matches the expected ordering"""
            result = self.client_get("/json/realm/linkifiers")
            actual_id_order = [
                linkifier["id"] for linkifier in self.assert_json_success(result)["linkifiers"]
            ]
            self.assertListEqual(expected_id_order, actual_id_order)

        def reorder_verify_succeed(expected_id_order: list[int]) -> None:
            """Send a reorder request and verify that it succeeds"""
            result = self.client_patch(
                "/json/realm/linkifiers",
                {"ordered_linkifier_ids": orjson.dumps(expected_id_order).decode()},
            )
            self.assert_json_success(result)

        reorder_verify_succeed([])
        self.assertEqual(
            RealmAuditLog.objects.filter(
                realm=iago.realm, event_type=AuditLogEventType.REALM_LINKIFIERS_REORDERED
            ).count(),
            0,
        )

        linkifiers = [
            {
                "pattern": "1#(?P<id>[123])",
                "url_template": "https://filter.com/foo/{id}",
            },
            {
                "pattern": "2#(?P<id>[123])",
                "url_template": "https://filter.com/bar/{id}",
            },
            {
                "pattern": "3#(?P<id>[123])",
                "url_template": "https://filter.com/baz/{id}",
            },
        ]
        original_id_order = []
        for linkifier in linkifiers:
            result = self.client_post("/json/realm/filters", linkifier)
            original_id_order.append(self.assert_json_success(result)["id"])
        assert_linkifier_order(original_id_order)
        self.assertListEqual([0, 1, 2], list(RealmFilter.objects.values_list("order", flat=True)))

        # The creation order orders the linkifiers by default.
        # When the order values are the same, fallback to order by ID.
        RealmFilter.objects.all().update(order=0)
        assert_linkifier_order(original_id_order)

        # This should successfully reorder the linkifiers.
        new_order = [original_id_order[2], original_id_order[1], original_id_order[0]]
        reorder_verify_succeed(new_order)
        assert_linkifier_audit_logs(new_order)
        assert_linkifier_order(new_order)

        # After reordering, newly created linkifier is ordered at the last, and
        # the other linkifiers are unchanged.
        result = self.client_post(
            "/json/realm/filters", {"pattern": "3#123", "url_template": "https://example.com"}
        )
        new_linkifier_id = self.assert_json_success(result)["id"]
        new_order = [*new_order, new_linkifier_id]
        assert_linkifier_order(new_order)

        # Deleting a linkifier should preserve the order.
        deleted_linkifier_id = new_order[2]
        result = self.client_delete(f"/json/realm/filters/{deleted_linkifier_id}")
        self.assert_json_success(result)
        new_order = [*new_order[:2], new_linkifier_id]
        assert_linkifier_order(new_order)

        # Extra non-existent ids are ignored.
        new_order = [new_order[2], new_order[0], new_order[1]]
        result = self.client_patch(
            "/json/realm/linkifiers", {"ordered_linkifier_ids": [deleted_linkifier_id, *new_order]}
        )
        self.assert_json_error(
            result, "The ordered list must enumerate all existing linkifiers exactly once"
        )

        # Duplicated IDs are not allowed.
        new_order = [*new_order, new_order[0]]
        result = self.client_patch("/json/realm/linkifiers", {"ordered_linkifier_ids": new_order})
        self.assert_json_error(result, "The ordered list must not contain duplicated linkifiers")

        # Incomplete lists of linkifiers are not allowed.
        result = self.client_patch(
            "/json/realm/linkifiers", {"ordered_linkifier_ids": new_order[:2]}
        )
        self.assert_json_error(
            result, "The ordered list must enumerate all existing linkifiers exactly once"
        )


class RealmLinkifiersReadHTTPTest(ZulipTransactionTestCase, LiveServerTestCase):
    def test_list_linkifiers_parity_with_rust(self) -> None:
        user = self.mit_user("sipbtest")
        other_realm = get_realm("zulip")
        session = SessionStore()
        session.update(
            {
                "_auth_user_id": str(user.id),
                "_auth_user_backend": "zproject.backends.DevAuthBackend",
                "_auth_user_hash": user.get_session_auth_hash(),
            }
        )
        session.create()
        auth = b64encode(f"{user.delivery_email}:{user.api_key}".encode()).decode()
        routes = [
            ("/api/v1/realm/linkifiers", {"Authorization": f"Basic {auth}"}),
            (
                "/json/realm/linkifiers",
                {"Cookie": f"{settings.SESSION_COOKIE_NAME}={session.session_key}"},
            ),
        ]
        django_port = urlsplit(self.live_server_url).port
        assert django_port is not None

        with TemporaryDirectory() as directory, ExitStack() as cleanup:
            cleanup.callback(session.delete)
            secret = Path(directory) / "secret"
            secret.write_text(settings.SECRET_KEY)
            environment = {
                "ZULIP_RUST_DJANGO_SECRET_KEY_FILE": str(secret),
                "ZULIP_RUST_DJANGO_AUTH_BACKENDS": orjson.dumps(
                    settings.AUTHENTICATION_BACKENDS
                ).decode(),
            }
            listener = (
                rust_http_service(environment)
                if os.environ.get("ZULIP_RUST_HTTP_BIN")
                else nullcontext(None)
            )
            with listener as rust_port:

                def check(
                    method: str, path: str, host: str, headers: dict[str, str], status: int
                ) -> bytes:
                    django = request_test_http(django_port, method, host, headers, path)
                    self.assertEqual(django[0], status, django[1])
                    if rust_port is not None:
                        result = request_test_http(rust_port, method, host, headers, path)
                        self.assertEqual(result[:3], django[:3])
                    return django[1]

                for path, headers in routes:
                    self.assertEqual(
                        orjson.loads(check("GET", path, user.realm.host, headers, 200))[
                            "linkifiers"
                        ],
                        [],
                    )

                later = RealmFilter.objects.create(
                    realm=user.realm,
                    pattern="later",
                    url_template="https://example.com/later",
                    order=8,
                )
                cleanup.callback(later.delete)
                earlier = RealmFilter.objects.create(
                    realm=user.realm,
                    pattern=r"پیگیری#(?P<id>\d+)",
                    url_template="https://example.com/issues/{id}",
                    order=2,
                    example_input="پیگیری#21",
                    reverse_template="پیگیری#{id}",
                    alternative_url_templates=[
                        "https://example.net/issues/{id}",
                        "https://example.org/issue/{id}",
                    ],
                )
                cleanup.callback(earlier.delete)
                other = RealmFilter.objects.create(
                    realm=other_realm,
                    pattern="別の組織",
                    url_template="https://example.com/other",
                    order=0,
                )
                cleanup.callback(other.delete)

                for path, headers in routes:
                    with self.subTest(path=path):
                        result = orjson.loads(check("GET", path, user.realm.host, headers, 200))
                        self.assertEqual(
                            result["linkifiers"],
                            [
                                {
                                    "pattern": earlier.pattern,
                                    "url_template": earlier.url_template,
                                    "id": earlier.id,
                                    "example_input": earlier.example_input,
                                    "reverse_template": earlier.reverse_template,
                                    "alternative_url_templates": earlier.alternative_url_templates,
                                },
                                {
                                    "pattern": later.pattern,
                                    "url_template": later.url_template,
                                    "id": later.id,
                                    "example_input": None,
                                    "reverse_template": None,
                                    "alternative_url_templates": [],
                                },
                            ],
                        )
                        self.assertEqual(check("HEAD", path, user.realm.host, headers, 200), b"")
                        check("GET", path, user.realm.host, {}, 401)
                api, basic = routes[0]
                with self.assertLogs(level="WARNING") as logs:
                    check("GET", api, other_realm.host, basic, 401)
                expected_warning = (
                    f"WARNING:root:User {user.delivery_email} ({user.realm.subdomain}) "
                    f"attempted to access API on wrong subdomain ({other_realm.subdomain})"
                )
                self.assertEqual(logs.output, [expected_warning])

                earlier.order = 9
                earlier.save(update_fields=["order"])
                result = orjson.loads(check("GET", api, user.realm.host, basic, 200))
                self.assertEqual(
                    [row["id"] for row in result["linkifiers"]], [later.id, earlier.id]
                )
