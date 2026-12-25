import copy
import os
from collections.abc import Iterator
from contextlib import contextmanager
from datetime import timedelta
from hashlib import sha256
from pathlib import Path
from stat import S_IMODE
from tempfile import TemporaryDirectory
from typing import TYPE_CHECKING, Any, TypedDict
from unittest import mock, skipUnless
from urllib.parse import urlencode

import orjson
from django.conf import settings
from django.core.management import CommandError, call_command
from django.utils.translation import gettext
from django.utils.translation import override as override_language
from typing_extensions import override

from zerver.actions.create_user import do_create_user
from zerver.actions.realm_settings import do_change_realm_permission_group_setting
from zerver.actions.user_groups import check_add_user_group, do_deactivate_user_group
from zerver.actions.user_settings import do_change_user_setting
from zerver.actions.users import do_deactivate_user
from zerver.lib.avatar import avatar_url, get_avatar_for_inaccessible_user
from zerver.lib.name_restrictions import is_disposable_domain
from zerver.lib.stream_color import STREAM_ASSIGNMENT_COLORS
from zerver.lib.stream_subscription import get_subscribed_stream_ids_for_user
from zerver.lib.test_classes import ZulipTestCase
from zerver.lib.test_rust_http import request_test_http, rust_http_service
from zerver.lib.thumbnail import MEDIUM_AVATAR_SIZE
from zerver.lib.user_groups import get_user_group_direct_member_ids
from zerver.models import (
    DefaultStream,
    OnboardingUserMessage,
    RealmAuditLog,
    RealmDomain,
    RealmUserDefault,
    Recipient,
    Stream,
    Subscription,
    UserMessage,
    UserProfile,
)
from zerver.models.custom_profile_fields import CustomProfileField, CustomProfileFieldValue
from zerver.models.groups import NamedUserGroup, SystemGroups, UserGroupMembership
from zerver.models.realm_audit_logs import AuditLogEventType
from zerver.models.realms import get_fake_email_domain, get_realm
from zerver.models.recipients import get_or_create_direct_message_group
from zerver.models.streams import get_stream

if TYPE_CHECKING:
    from django.test.client import _MonkeyPatchedWSGIResponse as TestHttpResponse


class SCIMHeadersDict(TypedDict):
    HTTP_AUTHORIZATION: str


class SCIMTestCase(ZulipTestCase):
    @override
    def setUp(self) -> None:
        super().setUp()
        self.realm = get_realm("zulip")

    def scim_headers(self) -> SCIMHeadersDict:
        return {"HTTP_AUTHORIZATION": f"Bearer {settings.SCIM_CONFIG['zulip']['bearer_token']}"}

    def generate_user_schema(
        self,
        user_profile: UserProfile,
        expected_custom_profile_fields: dict[str, str] | None = None,
    ) -> dict[str, Any]:
        d: dict[str, Any] = {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
            "id": str(user_profile.id),
            "userName": user_profile.delivery_email,
            "name": {"formatted": user_profile.full_name},
            "displayName": user_profile.full_name,
            "role": UserProfile.ROLE_ID_TO_API_NAME[user_profile.role],
            "active": True,
            "meta": {
                "resourceType": "User",
                "created": user_profile.date_joined.isoformat(),
                "lastModified": user_profile.date_joined.isoformat(),
                "location": f"http://zulip.testserver/scim/v2/Users/{user_profile.id}",
            },
        }
        if expected_custom_profile_fields is not None:
            d.update(expected_custom_profile_fields)
        return d

    def assert_uniqueness_error(self, result: "TestHttpResponse", extra_message: str) -> None:
        self.assertEqual(result.status_code, 409)
        output_data = orjson.loads(result.content)

        expected_response_schema = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:Error"],
            "detail": f"Email address already in use: {extra_message}",
            "status": 409,
            "scimType": "uniqueness",
        }
        self.assertEqual(output_data, expected_response_schema)

    @contextmanager
    def mock_name_formatted_included(self, value: bool) -> Iterator[None]:
        config_dict = copy.deepcopy(settings.SCIM_CONFIG)
        config_dict["zulip"]["name_formatted_included"] = value
        with self.settings(SCIM_CONFIG=config_dict):
            yield

    @contextmanager
    def mock_custom_profile_field_map(self, field_map: dict[str, str]) -> Iterator[None]:
        config_dict = copy.deepcopy(settings.SCIM_CONFIG)
        config_dict["zulip"]["custom_profile_field_map"] = field_map
        with self.settings(SCIM_CONFIG=config_dict):
            yield


class TestRustSCIMReadPolicy(SCIMTestCase):
    def test_exports_guest_creation_only_when_explicitly_enabled(self) -> None:
        with (
            TemporaryDirectory() as directory,
            self.settings(
                EXTERNAL_URI_SCHEME="https://",
                BILLING_ENABLED=False,
                ZULIP_SERVICE_PUSH_NOTIFICATIONS=False,
                EXTRA_INSTALLED_APPS=[],
            ),
        ):
            path = Path(directory) / "policy.json"
            call_command("export_rust_scim_reads", str(path), "zulip", user_creation=True)
            policy = orjson.loads(path.read_bytes())
            self.assertNotIn("create_guests_without_streams", policy)
            self.assertEqual(
                policy["restricted_user_profile"],
                {
                    "email_domain": get_fake_email_domain(self.realm.host),
                    "avatar_url": get_avatar_for_inaccessible_user(),
                },
            )

            config = copy.deepcopy(settings.SCIM_CONFIG)
            config["zulip"]["create_guests_without_streams"] = True
            with self.settings(SCIM_CONFIG=config):
                call_command("export_rust_scim_reads", str(path), "zulip", user_creation=True)
            self.assertIs(orjson.loads(path.read_bytes())["create_guests_without_streams"], True)

    def test_exports_the_effective_email_avatar_policy(self) -> None:
        default_url = "https://assets.example.com/avatar.png?default=1#preview"
        with (
            TemporaryDirectory() as directory,
            self.settings(
                EXTERNAL_URI_SCHEME="https://",
                ENABLE_GRAVATAR=True,
                GRAVATAR_REALM_OVERRIDE={self.realm.id: False},
                DEFAULT_AVATAR_URI=default_url,
            ),
        ):
            path = Path(directory) / "policy.json"
            call_command(
                "export_rust_scim_reads", str(path), "zulip", user_email_avatar_updates=True
            )
            self.assertEqual(
                orjson.loads(path.read_bytes())["user_email_avatar"],
                {"kind": "default", "url": default_url},
            )
            with self.settings(
                ENABLE_GRAVATAR=False, GRAVATAR_REALM_OVERRIDE={self.realm.id: True}
            ):
                call_command(
                    "export_rust_scim_reads", str(path), "zulip", user_email_avatar_updates=True
                )
            self.assertEqual(
                orjson.loads(path.read_bytes())["user_email_avatar"],
                {"kind": "gravatar", "medium_size": MEDIUM_AVATAR_SIZE},
            )

    def test_exports_the_effective_disposable_email_domains(self) -> None:
        with (
            TemporaryDirectory() as directory,
            mock.patch(
                "zerver.management.commands.export_rust_disposable_email_domains.DISPOSABLE_DOMAINS",
                {"mailinator.com", "airsi.de"},
            ),
        ):
            path = Path(directory) / "domains.json"
            call_command("export_rust_disposable_email_domains", str(path))
            self.assertTrue(is_disposable_domain("mailinator.com"))
            self.assertFalse(is_disposable_domain("airsi.de"))
            self.assertEqual(orjson.loads(path.read_bytes()), {"domains": ["mailinator.com"]})

    def test_exports_the_canonical_organization_and_a_private_digest(self) -> None:
        with TemporaryDirectory() as directory, self.settings(EXTERNAL_URI_SCHEME="https://"):
            path = Path(directory) / "scim.json"
            call_command("export_rust_scim_reads", str(path), "zulip")
            self.assertEqual(S_IMODE(path.stat().st_mode), 0o600)
            self.assertEqual(
                orjson.loads(path.read_bytes()),
                {
                    "origin": "https://zulip.testserver",
                    "realm_id": self.realm.id,
                    "realm_uuid": str(self.realm.uuid),
                    "realm_subdomain": "zulip",
                    "client_name": "test-scim-client",
                    "authorization_digest": list(sha256(b"Bearer token1234").digest()),
                    "name_formatted": True,
                },
            )

    def test_custom_resource_fields_keep_the_django_reader(self) -> None:
        with (
            TemporaryDirectory() as directory,
            self.settings(EXTERNAL_URI_SCHEME="https://"),
            self.mock_custom_profile_field_map({"department": "customDepartment"}),
        ):
            path = Path(directory) / "scim.json"
            with self.assertRaisesMessage(CommandError, "standard resource and host settings"):
                call_command("export_rust_scim_reads", str(path), "zulip")
            self.assertFalse(path.exists())

    def test_export_custom_resource_fields(self) -> None:
        with TemporaryDirectory() as directory, self.settings(EXTERNAL_URI_SCHEME="https://"):
            path = Path(directory) / "scim.json"
            fields = {"phone_number": "phoneNumber", "department": "customDepartment"}
            with self.mock_custom_profile_field_map(fields):
                call_command(
                    "export_rust_scim_reads", str(path), "zulip", "--custom-profile-field-reads"
                )
            self.assertEqual(orjson.loads(path.read_bytes())["custom_profile_fields"], fields)
            for invalid in (
                {"phone_number": "Username"},
                {"phone_number": ""},
                {"phone_number": "Office", "department": "office"},
            ):
                with (
                    self.subTest(invalid=invalid),
                    self.mock_custom_profile_field_map(invalid),
                    self.assertRaisesMessage(CommandError, "distinct custom attribute names"),
                ):
                    call_command(
                        "export_rust_scim_reads", str(path), "zulip", "--custom-profile-field-reads"
                    )
            with (
                self.mock_custom_profile_field_map({"phone_number": "a" * 4096}),
                self.assertRaisesMessage(CommandError, "exceeds 4096 bytes"),
            ):
                call_command(
                    "export_rust_scim_reads", str(path), "zulip", "--custom-profile-field-reads"
                )
            self.assertEqual(orjson.loads(path.read_bytes())["custom_profile_fields"], fields)

    def test_export_custom_profile_updates_includes_notification_bot(self) -> None:
        with TemporaryDirectory() as directory, self.settings(EXTERNAL_URI_SCHEME="https://"):
            path = Path(directory) / "scim.json"
            options = ("--custom-profile-field-reads", "--custom-profile-field-writes")
            with self.assertRaisesMessage(CommandError, "require a field mapping"):
                call_command("export_rust_scim_reads", str(path), "zulip", *options)
            self.assertFalse(path.exists())
            fields = {"phone_number": "phoneNumber", "birthday": "birthDate"}
            with self.mock_custom_profile_field_map(fields):
                call_command("export_rust_scim_reads", str(path), "zulip", *options)
            policy = orjson.loads(path.read_bytes())
            self.assertEqual(
                policy["custom_profile_notification_bot"],
                settings.NOTIFICATION_BOT,
            )
            self.assertEqual(policy["custom_profile_field_order"], ["phoneNumber", "birthDate"])

    @skipUnless(os.environ.get("ZULIP_RUST_HTTP_BIN"), "Rust HTTP listener is unavailable")
    def test_scim_http_listener_matches_django(self) -> None:
        # Use the committed test fixtures so both database connections see the same rows.
        hamlet = self.example_user("hamlet")
        foreign_user = self.lear_user("king")
        group = NamedUserGroup.objects.get(name="hamletcharacters", realm_for_sharding=self.realm)
        foreign_group = NamedUserGroup.objects.filter(
            realm_for_sharding=foreign_user.realm
        ).order_by("id")[0]
        users, groups = "/scim/v2/Users", "/scim/v2/Groups"
        user_path, group_path = f"{users}/{hamlet.id}", f"{groups}/{group.id}"
        search_path = f"{users}/.search"
        search_schema = {"schemas": ["urn:ietf:params:scim:api:messages:2.0:SearchRequest"]}
        search = orjson.dumps({**search_schema, "filter": 'userName ew "@zulip.com"'})
        user_filter = urlencode({"filter": "active eq true", "startIndex": 2, "count": 3})
        cases = [
            ("GET", user_path, 200, None),
            ("GET", group_path, 200, None),
            ("GET", f"{users}/{foreign_user.id}", 404, None),
            ("DELETE", f"{users}/{foreign_user.id}", 404, None),
            ("GET", f"{groups}/{foreign_group.id}", 404, None),
            ("GET", f"{users}?{user_filter}", 200, None),
            ("GET", f"{groups}?startIndex=2&count=3", 200, None),
            ("GET", f"{users}?startIndex=0&count=invalid&filter=invalid", 400, None),
            ("GET", f"{groups}?count=-1", 400, None),
            ("GET", f"{users}?count=", 400, None),
            ("GET", f"{groups}?count=x%27y", 400, None),
            ("GET", f"{groups}?startIndex=3&count=-1", 200, None),
            ("GET", f"{users}?startIndex=+%2B0_2+&count=%2B0_2", 200, None),
            ("GET", f"{users}?filter=active+eq+true&count=-1", 200, None),
            ("GET", f"{groups}?filter=displayName+co+%22a%22&startIndex=2&count=-3", 200, None),
            ("POST", f"{search_path}?startIndex=2&count=2", 200, search),
            ("POST", f"{search_path}?startIndex=-1", 400, search),
            ("POST", f"{search_path}?count=not-a-number", 400, search),
            ("POST", f"{search_path}?count=-1", 200, search),
            ("POST", f"{search_path}?startIndex=0", 400, b"{}"),
            ("POST", search_path, 400, None),
            ("POST", search_path, 400, b"{}"),
            ("POST", search_path, 400, b'{"schemas":[]}'),
            ("POST", search_path, 400, orjson.dumps(search_schema)),
            ("POST", search_path, 400, orjson.dumps({**search_schema, "filter": ""})),
            (
                "POST",
                f"{search_path}?{user_filter}",
                400,
                orjson.dumps({**search_schema, "filter": None}),
            ),
            ("POST", f"{search_path}?{user_filter}", 200, orjson.dumps(search_schema)),
            ("DELETE", user_path, 400, None),
            ("DELETE", group_path, 501, None),
            ("HEAD", user_path, 405, None),
            ("OPTIONS", group_path, 405, None),
            ("OPTIONS", search_path, 405, None),
        ]
        root_paths = ("/scim/v2/", "/scim/v2/.search")
        for path in root_paths:
            for method in ("GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"):
                body = b"{}" if method in {"POST", "PUT", "PATCH"} else None
                cases.append((method, f"{path}?fixture=1", 501, body))
        headers = {
            "Authorization": self.scim_headers()["HTTP_AUTHORIZATION"],
            "Accept-Language": "en",
        }
        with TemporaryDirectory() as directory, self.settings(EXTERNAL_URI_SCHEME="https://"):
            policy_path = Path(directory) / "scim.json"
            call_command("export_rust_scim_reads", str(policy_path), self.realm.subdomain)
            host = self.realm.host
            with rust_http_service({"ZULIP_RUST_SCIM_READS_POLICY": str(policy_path)}) as port:
                for method, path, status, body in cases:
                    with self.subTest(method=method, path=path):
                        django = self.client.generic(
                            method,
                            path,
                            data=body or b"",
                            content_type="application/scim+json",
                            secure=True,
                            headers={**headers, "Host": host},
                        )
                        rust_status, rust_body, rust_headers, _ = request_test_http(
                            port,
                            method,
                            host,
                            {
                                **headers,
                                **(
                                    {"Content-Type": "application/scim+json"}
                                    if body is not None or method == "POST"
                                    else {}
                                ),
                            },
                            path,
                            body=body,
                            extra_response_headers=("Allow", "X-Accel-Redirect"),
                        )
                        self.assertEqual(django.status_code, status)
                        self.assertIsNone(rust_headers["X-Accel-Redirect"])
                        self.assertEqual(rust_status, status)
                        for header in (
                            "Content-Type",
                            "Content-Language",
                            "Vary",
                            "Location",
                            "Allow",
                        ):
                            self.assertEqual(
                                rust_headers[header], django.headers.get(header), header
                            )
                        if status == 400:
                            self.assertEqual(rust_body, django.content)
                        elif django.content:
                            self.assertEqual(orjson.loads(rust_body), orjson.loads(django.content))
                        else:
                            self.assertEqual(rust_body, b"")

                for request_host, authorization in (
                    (host, "Bearer other-fixture-token"),
                    (foreign_user.realm.host, headers["Authorization"]),
                ):
                    for method, path in (
                        ("GET", user_path),
                        ("GET", root_paths[0]),
                        ("POST", search_path),
                    ):
                        with self.subTest(
                            host=request_host, method=method, path=path, fallback=True
                        ):
                            status, _, rust_headers, _ = request_test_http(
                                port,
                                method,
                                request_host,
                                {
                                    "Authorization": authorization,
                                    "Content-Type": "application/scim+json",
                                },
                                path,
                                extra_response_headers=("X-Accel-Redirect",),
                            )
                            self.assertEqual(status, 501)
                            self.assertEqual(
                                rust_headers["X-Accel-Redirect"], "@zulip_django_scim_reads"
                            )

                status, _, rust_headers, _ = request_test_http(
                    port,
                    "POST",
                    host,
                    {**headers, "Content-Type": "application/scim+json"},
                    search_path,
                    body=b"{",
                    extra_response_headers=("X-Accel-Redirect",),
                )
                self.assertEqual(status, 501)
                self.assertEqual(rust_headers["X-Accel-Redirect"], "@zulip_django_scim_reads")


class TestNonSCIMAPIAccess(SCIMTestCase):
    def test_scim_client_cant_access_different_apis(self) -> None:
        """
        Verify that the SCIM client credentials can't be used to get
        authenticated for non-SCIM API.
        """
        hamlet = self.example_user("hamlet")

        # First verify validate_scim_bearer_token doesn't even get called,
        # as verification of SCIM credentials shouldn't even be attempted,
        # because we're not querying a SCIM endpoint.
        with mock.patch("zerver.middleware.validate_scim_bearer_token", return_value=None) as m:
            result = self.client_get(f"/api/v1/users/{hamlet.id}", {}, **self.scim_headers())

        # The SCIM format of the Authorization header (bearer token) is rejected as a bad request
        # by our regular API authentication logic.
        self.assert_json_error(result, "This endpoint requires HTTP basic authentication.", 400)
        m.assert_not_called()

        # Now simply test end-to-end that access gets denied, without any mocking
        # interfering with the process.
        result = self.client_get(f"/api/v1/users/{hamlet.id}", {}, **self.scim_headers())
        self.assert_json_error(result, "This endpoint requires HTTP basic authentication.", 400)


class TestExceptionDetailsNotRevealedToClient(SCIMTestCase):
    def test_exception_details_not_revealed_to_client(self) -> None:
        """
        Verify that, unlike in default django-scim2 behavior, details of an exception
        are not revealed in the HttpResponse.
        """
        with (
            mock.patch(
                "zerver.lib.scim.ZulipSCIMUser.to_dict", side_effect=Exception("test exception")
            ),
            self.assertLogs("django_scim.views", "ERROR") as mock_scim_logger,
            self.assertLogs("django.request", "ERROR") as mock_request_logger,
        ):
            result = self.client_get("/scim/v2/Users", {}, **self.scim_headers())
            # Only a generic error message is returned:
            self.assertEqual(
                orjson.loads(result.content),
                {
                    "schemas": ["urn:ietf:params:scim:api:messages:2.0:Error"],
                    "detail": "Exception occurred while processing the SCIM request",
                    "status": 500,
                },
            )
            # Details of the exception still get internally logged as expected:
            self.assertIn("test exception", mock_scim_logger.output[0])
            self.assertIn("Internal Server Error: /scim/v2/Users", mock_request_logger.output[0])


class TestSCIMUser(SCIMTestCase):
    def test_bad_authentication(self) -> None:
        hamlet = self.example_user("hamlet")

        result = self.client_get(f"/scim/v2/Users/{hamlet.id}", {})
        self.assertEqual(result.status_code, 401)
        self.assertEqual(result.headers["WWW-Authenticate"], 'Basic realm="django-scim2"')

        result = self.client_get(
            f"/scim/v2/Users/{hamlet.id}", {"HTTP_AUTHORIZATION": "Bearer wrong"}
        )
        self.assertEqual(result.status_code, 401)
        self.assertEqual(result.headers["WWW-Authenticate"], 'Basic realm="django-scim2"')

    def test_get_by_id(self) -> None:
        hamlet = self.example_user("hamlet")
        expected_response_schema = self.generate_user_schema(hamlet)

        result = self.client_get(f"/scim/v2/Users/{hamlet.id}", {}, **self.scim_headers())

        self.assertEqual(result.status_code, 200)
        output_data = orjson.loads(result.content)
        self.assertEqual(output_data, expected_response_schema)

    def test_get_basic_filter_by_username(self) -> None:
        hamlet = self.example_user("hamlet")

        expected_response_schema = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:ListResponse"],
            "totalResults": 1,
            "itemsPerPage": 1,
            "startIndex": 1,
            "Resources": [self.generate_user_schema(hamlet)],
        }

        result = self.client_get(
            f'/scim/v2/Users?filter=userName eq "{hamlet.delivery_email}"',
            {},
            **self.scim_headers(),
        )
        self.assertEqual(result.status_code, 200)
        output_data = orjson.loads(result.content)
        self.assertEqual(output_data, expected_response_schema)

        # Now we verify the filter feature doesn't allow access to users
        # on different subdomains.
        different_realm_user = self.mit_user("starnine")
        self.assertNotEqual(different_realm_user.realm_id, hamlet.realm_id)

        result = self.client_get(
            f'/scim/v2/Users?filter=userName eq "{different_realm_user.delivery_email}"',
            {},
            **self.scim_headers(),
        )
        self.assertEqual(result.status_code, 200)
        output_data = orjson.loads(result.content)

        expected_empty_results_response_schema = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:ListResponse"],
            "totalResults": 0,
            "itemsPerPage": 0,
            "startIndex": 1,
            "Resources": [],
        }

        self.assertEqual(output_data, expected_empty_results_response_schema)

    def test_get_basic_filter_by_username_case_insensitive(self) -> None:
        """
        Verifies that the "userName eq XXXX" syntax is case-insensitive.
        """

        hamlet = self.example_user("hamlet")

        # The assumption for the test to make sense is that these two are not the same:
        self.assertNotEqual(hamlet.delivery_email.upper(), hamlet.delivery_email)

        expected_response_schema = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:ListResponse"],
            "totalResults": 1,
            "itemsPerPage": 1,
            "startIndex": 1,
            "Resources": [self.generate_user_schema(hamlet)],
        }

        result = self.client_get(
            f'/scim/v2/Users?filter=userName eq "{hamlet.delivery_email.upper()}"',
            {},
            **self.scim_headers(),
        )
        self.assertEqual(result.status_code, 200)
        output_data = orjson.loads(result.content)
        self.assertEqual(output_data, expected_response_schema)

    def test_get_all_with_pagination(self) -> None:
        realm = get_realm("zulip")

        result_all = self.client_get("/scim/v2/Users", {}, **self.scim_headers())
        self.assertEqual(result_all.status_code, 200)
        output_data_all = orjson.loads(result_all.content)

        count = UserProfile.objects.filter(realm=realm, is_bot=False).count()
        expected_response_schema = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:ListResponse"],
            "totalResults": count,
            "itemsPerPage": count,
            "startIndex": 1,
            "Resources": [
                self.generate_user_schema(user_profile)
                for user_profile in UserProfile.objects.filter(realm=realm, is_bot=False).order_by(
                    "id"
                )
            ],
        }

        self.assertEqual(output_data_all, expected_response_schema)

        # Test pagination works, as defined in https://datatracker.ietf.org/doc/html/rfc7644#section-3.4.2.4
        result_offset_limited = self.client_get(
            "/scim/v2/Users?startIndex=4&count=3", {}, **self.scim_headers()
        )
        self.assertEqual(result_offset_limited.status_code, 200)
        output_data_offset_limited = orjson.loads(result_offset_limited.content)
        self.assertEqual(output_data_offset_limited["itemsPerPage"], 3)
        self.assertEqual(output_data_offset_limited["startIndex"], 4)
        self.assertEqual(
            output_data_offset_limited["totalResults"], output_data_all["totalResults"]
        )
        self.assert_length(output_data_offset_limited["Resources"], 3)

        self.assertEqual(output_data_offset_limited["Resources"], output_data_all["Resources"][3:6])

    def test_get_user_with_no_name_formatted_included_config(self) -> None:
        """
        Some clients don't support name.formatted and rely and name.givenName and name.familyName.
        We have the name_formatted_included configuration option for it for supporting that
        behavior. Here we test the return dict representation of the User has the appropriate
        format and values.
        """
        hamlet = self.example_user("hamlet")
        self.set_full_name(hamlet, "آزاده  احمدی")
        expected_response_schema = self.generate_user_schema(hamlet)
        expected_response_schema["name"] = {"givenName": "آزاده", "familyName": " احمدی"}

        with self.mock_name_formatted_included(False):
            result = self.client_get(f"/scim/v2/Users/{hamlet.id}", {}, **self.scim_headers())

        self.assertEqual(result.status_code, 200)
        output_data = orjson.loads(result.content)
        self.assertEqual(output_data, expected_response_schema)

        self.set_full_name(hamlet, "Firstnameonly")
        expected_response_schema = self.generate_user_schema(hamlet)
        expected_response_schema["name"] = {"givenName": "Firstnameonly", "familyName": ""}

        with self.mock_name_formatted_included(False):
            result = self.client_get(f"/scim/v2/Users/{hamlet.id}", {}, **self.scim_headers())

        self.assertEqual(result.status_code, 200)
        output_data = orjson.loads(result.content)
        self.assertEqual(output_data, expected_response_schema)

    def test_search_users(self) -> None:
        """
        Tests a basic .search POST query:
        https://datatracker.ietf.org/doc/html/rfc7644#section-3.4.3
        """
        realm = get_realm("zulip")

        # A payload to find all users whose email ends with @zulip.com
        payload = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:SearchRequest"],
            "filter": 'userName ew "@zulip.com"',
        }
        result = self.client_post(
            "/scim/v2/Users/.search",
            payload,
            content_type="application/json",
            **self.scim_headers(),
        )
        self.assertEqual(result.status_code, 200)
        output_data = orjson.loads(result.content)

        user_query = UserProfile.objects.filter(
            realm=realm, is_bot=False, delivery_email__endswith="@zulip.com"
        )
        count = user_query.count()
        expected_response_schema = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:ListResponse"],
            "totalResults": count,
            "itemsPerPage": count,
            "startIndex": 1,
            "Resources": [
                self.generate_user_schema(user_profile)
                for user_profile in UserProfile.objects.filter(
                    realm=realm, is_bot=False, delivery_email__endswith="@zulip.com"
                ).order_by("id")
            ],
        }

        self.assertEqual(output_data, expected_response_schema)

    def test_post(self) -> None:
        # A payload for creating a new user with the specified account details.
        payload = {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
            "userName": "newuser@zulip.com",
            "name": {"formatted": "New User", "givenName": "New", "familyName": "User"},
            "active": True,
        }

        original_user_count = UserProfile.objects.count()
        result = self.client_post(
            "/scim/v2/Users", payload, content_type="application/json", **self.scim_headers()
        )

        self.assertEqual(result.status_code, 201)
        output_data = orjson.loads(result.content)

        new_user_count = UserProfile.objects.count()
        self.assertEqual(new_user_count, original_user_count + 1)

        new_user = UserProfile.objects.last()
        assert new_user is not None
        self.assertEqual(new_user.delivery_email, "newuser@zulip.com")
        self.assertEqual(new_user.full_name, "New User")
        self.assertEqual(new_user.role, UserProfile.ROLE_MEMBER)

        expected_response_schema = self.generate_user_schema(new_user)
        self.assertEqual(output_data, expected_response_schema)

    def test_post_with_role(self) -> None:
        # A payload for creating a new user with the specified account details, including
        # specifying the role.

        # Start with a payload with an invalid role value, to test error handling.
        payload = {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
            "userName": "newuser@zulip.com",
            "name": {"formatted": "New User", "givenName": "New", "familyName": "User"},
            "active": True,
            "role": "wrongrole",
        }

        result = self.client_post(
            "/scim/v2/Users", payload, content_type="application/json", **self.scim_headers()
        )
        self.assertEqual(
            orjson.loads(result.content),
            {
                "schemas": ["urn:ietf:params:scim:api:messages:2.0:Error"],
                "detail": "Invalid role: wrongrole. Valid values are: ['owner', 'administrator', 'moderator', 'member', 'guest']",
                "status": 400,
            },
        )

        # Now fix the role to make a valid request to create an administrator and proceed.
        payload["role"] = "administrator"
        result = self.client_post(
            "/scim/v2/Users", payload, content_type="application/json", **self.scim_headers()
        )

        self.assertEqual(result.status_code, 201)
        output_data = orjson.loads(result.content)

        new_user = UserProfile.objects.last()
        assert new_user is not None
        self.assertEqual(new_user.delivery_email, "newuser@zulip.com")
        self.assertEqual(new_user.role, UserProfile.ROLE_REALM_ADMINISTRATOR)

        expected_response_schema = self.generate_user_schema(new_user)
        self.assertEqual(output_data, expected_response_schema)

    def test_post_create_guest_user_without_streams(self) -> None:
        @contextmanager
        def mock_create_guests_without_streams() -> Iterator[None]:
            config_dict = copy.deepcopy(settings.SCIM_CONFIG)
            config_dict["zulip"]["create_guests_without_streams"] = True
            with self.settings(SCIM_CONFIG=config_dict):
                yield

        DefaultStream.objects.get_or_create(
            realm=self.realm, stream=get_stream("Denmark", self.realm)
        )
        payload = {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
            "userName": "newuser@zulip.com",
            "name": {"formatted": "New User", "givenName": "New", "familyName": "User"},
            "active": True,
            "role": "guest",
        }
        with mock_create_guests_without_streams():
            result = self.client_post(
                "/scim/v2/Users", payload, content_type="application/json", **self.scim_headers()
            )

        self.assertEqual(result.status_code, 201)
        output_data = orjson.loads(result.content)

        new_user = UserProfile.objects.last()
        assert new_user is not None
        self.assertEqual(new_user.delivery_email, "newuser@zulip.com")
        self.assertEqual(new_user.role, UserProfile.ROLE_GUEST)

        expected_response_schema = self.generate_user_schema(new_user)
        self.assertEqual(output_data, expected_response_schema)

        self.assertEqual(list(get_subscribed_stream_ids_for_user(new_user)), [])
        self.assertEqual(
            list(
                UserGroupMembership.objects.filter(user_profile=new_user).values_list(
                    "user_group__named_user_group__name", flat=True
                )
            ),
            ["role:everyone"],
        )

    def test_post_enrolls_guest_and_respects_default_channel_history(self) -> None:
        DefaultStream.objects.filter(realm=self.realm).delete()
        protected = get_stream("Denmark", self.realm)
        protected.history_public_to_subscribers = False
        protected.save(update_fields=["history_public_to_subscribers"])
        ordinary = get_stream("Verona", self.realm)
        web = get_stream("Rome", self.realm)
        sender = self.example_user("hamlet")
        messages = {}
        for channel in (protected, ordinary, web):
            self.subscribe(sender, channel.name)
            DefaultStream.objects.create(realm=self.realm, stream=channel)
            messages[channel.id] = self.send_stream_message(sender, channel.name)
        config = copy.deepcopy(settings.SCIM_CONFIG)
        config["zulip"]["create_guests_without_streams"] = False
        email = "guest-with-default-channels@example.org"
        with self.settings(SCIM_CONFIG=config):
            result = self.client_post(
                "/scim/v2/Users",
                {
                    "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
                    "userName": email,
                    "name": {"formatted": "Guest With Channels"},
                    "active": True,
                    "role": "guest",
                },
                content_type="application/json",
                **self.scim_headers(),
            )
        self.assertEqual(result.status_code, 201)
        user = UserProfile.objects.get(realm=self.realm, delivery_email=email)
        self.assertTrue(user.is_guest)
        self.assertCountEqual(get_subscribed_stream_ids_for_user(user), list(messages))
        receipts = UserMessage.objects.filter(user_profile=user, message_id__in=messages.values())
        self.assertCountEqual(
            receipts.values_list("message_id", flat=True), [messages[ordinary.id], messages[web.id]]
        )
        self.assertTrue(all(receipt.flags.historical for receipt in receipts))

    def test_post_introduces_a_new_guest_to_subscribers_of_their_default_channel(self) -> None:
        DefaultStream.objects.filter(realm=self.realm).delete()
        self.realm.can_access_all_users_group = NamedUserGroup.objects.get(
            realm_for_sharding=self.realm, name=SystemGroups.MEMBERS, is_system_group=True
        )
        self.realm.save(update_fields=["can_access_all_users_group"])
        channel = get_stream("Denmark", self.realm)
        subscriber = do_create_user(
            "shared-scim-member@example.org",
            None,
            self.realm,
            "Shared Member",
            acting_user=None,
            email_address_visibility=UserProfile.EMAIL_ADDRESS_VISIBILITY_ADMINS,
        )
        guest = self.example_user("polonius")
        self.subscribe(guest, channel.name)
        self.subscribe(subscriber, channel.name)
        DefaultStream.objects.create(realm=self.realm, stream=channel)
        config = copy.deepcopy(settings.SCIM_CONFIG)
        config["zulip"]["create_guests_without_streams"] = False
        email = "guest-with-shared-channel@example.org"
        with (
            self.settings(SCIM_CONFIG=config),
            mock.patch("zerver.actions.create_user.send_event_on_commit") as send_event,
        ):
            result = self.client_post(
                "/scim/v2/Users",
                {
                    "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
                    "userName": email,
                    "name": {"formatted": "New Shared Guest"},
                    "active": True,
                    "role": "guest",
                },
                content_type="application/json",
                **self.scim_headers(),
            )

        self.assertEqual(result.status_code, 201)
        user = UserProfile.objects.get(realm=self.realm, delivery_email=email)
        self.assertEqual(list(get_subscribed_stream_ids_for_user(user)), [channel.id])
        guest_events = [
            call.args[1]
            for call in send_event.call_args_list
            if user.id in call.args[2] and not call.args[1].inaccessible_user
        ]
        revealed_member = next(
            event.person for event in guest_events if event.person.user_id == subscriber.id
        )
        self.assertEqual(revealed_member.email, subscriber.email)
        self.assertIsNone(revealed_member.delivery_email)
        self.assertIn(guest.id, [event.person.user_id for event in guest_events])
        subscriber_events = [
            call.args[1]
            for call in send_event.call_args_list
            if guest.id in call.args[2] and call.args[1].person.user_id == user.id
        ]
        self.assertEqual([event.inaccessible_user for event in subscriber_events], [True, False])

    def test_post_creates_accounts_with_system_roles(self) -> None:
        for role, system_group in (
            ("moderator", SystemGroups.MODERATORS),
            ("administrator", SystemGroups.ADMINISTRATORS),
            ("owner", SystemGroups.OWNERS),
        ):
            with self.subTest(role=role):
                email = f"scim-{role}@example.org"
                result = self.client_post(
                    "/scim/v2/Users",
                    {
                        "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
                        "userName": email,
                        "name": {"formatted": f"SCIM {role.title()}"},
                        "active": True,
                        "role": role,
                    },
                    content_type="application/json",
                    **self.scim_headers(),
                )
                self.assertEqual(result.status_code, 201)
                user = UserProfile.objects.get(realm=self.realm, delivery_email=email)
                self.assertEqual(user.role, UserProfile.ROLE_API_NAME_TO_ID[role])
                self.assertEqual(user.is_realm_admin, role != "moderator")
                self.assertEqual(user.is_realm_owner, role == "owner")
                self.assertEqual(orjson.loads(result.content), self.generate_user_schema(user))
                self.assertEqual(
                    list(
                        UserGroupMembership.objects.filter(user_profile=user).values_list(
                            "user_group__named_user_group__name", flat=True
                        )
                    ),
                    [system_group],
                )
                welcome = UserMessage.objects.select_related("message").get(
                    user_profile=user,
                    message__sender__delivery_email=settings.WELCOME_BOT,
                    message__content__startswith="Hello, and welcome to Zulip!",
                )
                self.assertEqual(
                    "/help/moving-to-zulip" in welcome.message.content, user.is_realm_admin
                )

    def test_post_subscribes_member_to_default_channels_and_backfills_recent_messages(self) -> None:
        DefaultStream.objects.filter(realm=self.realm).delete()
        denmark = get_stream("Denmark", self.realm)
        verona = get_stream("Verona", self.realm)
        sender = self.example_user("hamlet")
        for channel, push in ((denmark, True), (verona, False)):
            channel.default_push_notifications = push
            channel.save(update_fields=["default_push_notifications"])
            DefaultStream.objects.create(realm=self.realm, stream=channel)
            self.subscribe(sender, channel.name)
        history = [
            self.send_stream_message(sender, (denmark, verona)[i % 2].name, f"Topic message {i}")
            for i in range(21)
        ]
        email = "scim-member-with-channel@example.org"
        result = self.client_post(
            "/scim/v2/Users",
            {
                "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
                "userName": email,
                "name": {"formatted": "New Channel Member"},
                "active": True,
            },
            content_type="application/json",
            **self.scim_headers(),
        )
        self.assertEqual(result.status_code, 201)
        user = UserProfile.objects.get(realm=self.realm, delivery_email=email)
        self.assertCountEqual(get_subscribed_stream_ids_for_user(user), [denmark.id, verona.id])
        subs = Subscription.objects.filter(
            user_profile=user, recipient__type=Recipient.STREAM
        ).order_by("recipient_id")
        self.assertEqual(list(subs.values_list("color", flat=True)), STREAM_ASSIGNMENT_COLORS[:2])
        self.assertEqual(
            dict(subs.values_list("recipient_id", "push_notifications")),
            {denmark.recipient_id: True, verona.recipient_id: None},
        )
        audits = RealmAuditLog.objects.filter(
            realm=self.realm,
            modified_user=user,
            event_type=AuditLogEventType.SUBSCRIPTION_CREATED,
        )
        self.assertCountEqual(
            audits.values_list("modified_stream_id", "acting_user_id", "event_last_message_id"),
            [(denmark.id, None, history[-1]), (verona.id, None, history[-1])],
        )
        receipts = list(
            UserMessage.objects.filter(user_profile=user, message_id__in=history).order_by(
                "message_id"
            )
        )
        self.assertEqual([receipt.message_id for receipt in receipts], history)
        self.assertTrue(all(receipt.flags.historical for receipt in receipts))
        self.assertEqual(
            [receipt.message_id for receipt in receipts if receipt.flags.read], history[:1]
        )

    def test_post_keeps_only_tracked_onboarding_history_unread(self) -> None:
        DefaultStream.objects.filter(realm=self.realm).delete()
        OnboardingUserMessage.objects.filter(realm=self.realm).delete()
        default = get_stream("Denmark", self.realm)
        other = get_stream("Verona", self.realm)
        DefaultStream.objects.create(realm=self.realm, stream=default)
        sender = self.example_user("hamlet")
        self.subscribe(sender, other.name)
        starred = self.send_stream_message(
            sender, other.name, "Tracked outside the default channel"
        )
        tracked = self.send_stream_message(sender, default.name, "Tracked in the default channel")
        ordinary = self.send_stream_message(sender, default.name, "Ordinary recent message")
        OnboardingUserMessage.objects.create(
            realm=self.realm, message_id=starred, flags=OnboardingUserMessage.flags.starred
        )
        OnboardingUserMessage.objects.create(realm=self.realm, message_id=tracked)

        email = "scim-with-onboarding@example.org"
        result = self.client_post(
            "/scim/v2/Users",
            {
                "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
                "userName": email,
                "name": {"formatted": "Onboarding Member"},
                "active": True,
            },
            content_type="application/json",
            **self.scim_headers(),
        )

        self.assertEqual(result.status_code, 201)
        user = UserProfile.objects.get(realm=self.realm, delivery_email=email)
        receipts = UserMessage.objects.filter(user_profile=user)
        self.assertEqual(list(get_subscribed_stream_ids_for_user(user)), [default.id])
        for message_id, read, star in [
            (starred, False, True),
            (tracked, False, False),
            (ordinary, True, False),
        ]:
            receipt = receipts.get(message_id=message_id)
            self.assertTrue(receipt.flags.historical)
            self.assertEqual(receipt.flags.read.is_set, read)
            self.assertEqual(receipt.flags.starred.is_set, star)
        welcome = receipts.select_related("message").get(
            message__sender__delivery_email=settings.WELCOME_BOT,
            message__content__startswith="Hello, and welcome to Zulip!",
        )
        self.assertIn("[Inbox](/#inbox)", welcome.message.content)
        self.assertTrue(welcome.flags.starred)

    def test_post_hides_created_profile_from_guests_with_restricted_access(self) -> None:
        DefaultStream.objects.filter(realm=self.realm).delete()
        RealmUserDefault.objects.filter(realm=self.realm).update(
            email_address_visibility=UserProfile.EMAIL_ADDRESS_VISIBILITY_EVERYONE
        )
        self.realm.can_access_all_users_group = NamedUserGroup.objects.get(
            realm_for_sharding=self.realm, name=SystemGroups.MEMBERS, is_system_group=True
        )
        self.realm.save(update_fields=["can_access_all_users_group"])
        guest = self.example_user("polonius")
        member = self.example_user("hamlet")
        email = "new-member@example.org"
        with mock.patch("zerver.actions.create_user.send_event_on_commit") as send_event:
            result = self.client_post(
                "/scim/v2/Users",
                {
                    "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
                    "userName": email,
                    "name": {"formatted": "New Member"},
                    "active": True,
                },
                content_type="application/json",
                **self.scim_headers(),
            )
        self.assertEqual(result.status_code, 201)
        full, hidden = send_event.call_args_list
        user = UserProfile.objects.get(realm=self.realm, delivery_email=email)
        self.assertIn(member.id, full.args[2])
        self.assertNotIn(guest.id, full.args[2])
        self.assertEqual(full.args[1].person.delivery_email, email)
        self.assertIn(guest.id, hidden.args[2])
        self.assertNotIn(member.id, hidden.args[2])
        self.assertTrue(hidden.args[1].inaccessible_user)
        self.assertIsNone(hidden.args[1].person.delivery_email)
        self.assertEqual(
            hidden.args[1].person.email, f"user{user.id}@{get_fake_email_domain(self.realm.host)}"
        )

    def test_post_reveals_new_profile_only_to_guests_on_a_shared_default_channel(self) -> None:
        DefaultStream.objects.filter(realm=self.realm).delete()
        subscribing_guest = self.example_user("polonius")
        other_guest = do_create_user(
            "unrelated-scim-guest@example.org",
            None,
            self.realm,
            "Unrelated Guest",
            role=UserProfile.ROLE_GUEST,
            acting_user=None,
            add_initial_stream_subscriptions=False,
        )
        self.realm.can_access_all_users_group = NamedUserGroup.objects.get(
            realm_for_sharding=self.realm, name=SystemGroups.MEMBERS, is_system_group=True
        )
        self.realm.save(update_fields=["can_access_all_users_group"])
        RealmUserDefault.objects.filter(realm=self.realm).update(
            email_address_visibility=UserProfile.EMAIL_ADDRESS_VISIBILITY_ADMINS
        )
        channel = get_stream("Verona", self.realm)
        self.assertIn(channel.id, get_subscribed_stream_ids_for_user(subscribing_guest))
        self.assertNotIn(channel.id, get_subscribed_stream_ids_for_user(other_guest))
        DefaultStream.objects.create(realm=self.realm, stream=channel)

        with mock.patch("zerver.actions.create_user.send_event_on_commit") as send_event:
            result = self.client_post(
                "/scim/v2/Users",
                {
                    "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
                    "userName": "new-shared-member@example.org",
                    "name": {"formatted": "New Shared Member"},
                    "active": True,
                },
                content_type="application/json",
                **self.scim_headers(),
            )

        self.assertEqual(result.status_code, 201)
        placeholder, revealed = [
            call.args[1]
            for call in send_event.call_args_list
            if subscribing_guest.id in call.args[2]
        ]
        self.assertTrue(placeholder.inaccessible_user)
        self.assertFalse(revealed.inaccessible_user)
        self.assertEqual(revealed.person.full_name, "New Shared Member")
        self.assertIsNone(revealed.person.delivery_email)
        self.assertEqual(
            [call.args[1] for call in send_event.call_args_list if other_guest.id in call.args[2]],
            [placeholder],
        )

    def test_post_uses_an_alias_and_limits_access_to_delivery_email(self) -> None:
        DefaultStream.objects.filter(realm=self.realm).delete()
        for visibility in (
            UserProfile.EMAIL_ADDRESS_VISIBILITY_MEMBERS,
            UserProfile.EMAIL_ADDRESS_VISIBILITY_MODERATORS,
            UserProfile.EMAIL_ADDRESS_VISIBILITY_ADMINS,
            UserProfile.EMAIL_ADDRESS_VISIBILITY_NOBODY,
        ):
            with self.subTest(visibility=visibility):
                RealmUserDefault.objects.filter(realm=self.realm).update(
                    email_address_visibility=visibility
                )
                email = f"new-member-{visibility}@example.org"
                with mock.patch("zerver.actions.create_user.send_event_on_commit") as send_event:
                    result = self.client_post(
                        "/scim/v2/Users",
                        {
                            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
                            "userName": email,
                            "name": {"formatted": f"New Member {visibility}"},
                            "active": True,
                        },
                        content_type="application/json",
                        **self.scim_headers(),
                    )

                self.assertEqual(result.status_code, 201)
                self.assertEqual(orjson.loads(result.content)["userName"], email)
                user = UserProfile.objects.get(realm=self.realm, delivery_email=email)
                alias = f"user{user.id}@{get_fake_email_domain(self.realm.host)}"
                self.assertEqual(user.email, alias)
                self.assertEqual(user.email_address_visibility, visibility)
                allowed = {
                    viewer.id
                    for viewer in self.realm.get_active_users()
                    if viewer.id == user.id
                    or visibility
                    in UserProfile.ROLE_TO_ACCESSIBLE_EMAIL_ADDRESS_VISIBILITY_IDS[viewer.role]
                }
                full, redacted = send_event.call_args_list
                self.assertEqual(set(full.args[2]), allowed)
                self.assertEqual(
                    set(redacted.args[2]),
                    set(self.realm.get_active_users().values_list("id", flat=True)) - allowed,
                )
                self.assertEqual(full.args[1].person.email, alias)
                self.assertEqual(redacted.args[1].person.email, alias)
                self.assertEqual(full.args[1].person.delivery_email, email)
                self.assertIsNone(redacted.args[1].person.delivery_email)

    def test_post_with_no_name_formatted_included_config(self) -> None:
        # A payload for creating a new user with the specified account details.
        payload = {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
            "userName": "newuser@zulip.com",
            "name": {"givenName": "New", "familyName": "User"},
            "active": True,
        }

        original_user_count = UserProfile.objects.count()
        with self.mock_name_formatted_included(False):
            result = self.client_post(
                "/scim/v2/Users", payload, content_type="application/json", **self.scim_headers()
            )

        self.assertEqual(result.status_code, 201)
        output_data = orjson.loads(result.content)

        new_user_count = UserProfile.objects.count()
        self.assertEqual(new_user_count, original_user_count + 1)

        new_user = UserProfile.objects.last()
        assert new_user is not None
        self.assertEqual(new_user.delivery_email, "newuser@zulip.com")
        self.assertEqual(new_user.full_name, "New User")

        expected_response_schema = self.generate_user_schema(new_user)
        expected_response_schema["name"] = {"givenName": "New", "familyName": "User"}
        self.assertEqual(output_data, expected_response_schema)

    def test_post_email_exists(self) -> None:
        hamlet = self.example_user("hamlet")
        # A payload for creating a new user with an email that already exists. Thus
        # this should fail.
        payload = {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
            "userName": hamlet.delivery_email,
            "name": {"formatted": "New User", "givenName": "New", "familyName": "User"},
            "active": True,
        }

        original_user_count = UserProfile.objects.count()
        for email in (hamlet.delivery_email, hamlet.delivery_email.upper()):
            with self.subTest(email=email):
                payload["userName"] = email
                result = self.client_post(
                    "/scim/v2/Users",
                    payload,
                    content_type="application/json",
                    **self.scim_headers(),
                )
                self.assert_uniqueness_error(result, f"['{email} already has an account']")

        do_deactivate_user(hamlet, acting_user=None)
        audit_id = RealmAuditLog.objects.latest("id").id
        result = self.client_post(
            "/scim/v2/Users", payload, content_type="application/json", **self.scim_headers()
        )
        self.assert_uniqueness_error(result, "['Account has been deactivated.']")
        self.assertEqual(UserProfile.objects.count(), original_user_count)
        self.assertFalse(RealmAuditLog.objects.filter(id__gt=audit_id).exists())

    def test_post_name_attribute_missing(self) -> None:
        base_payload = {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
            "userName": "newuser@zulip.com",
        }

        cases: list[tuple[dict[str, object], bool]] = [
            ({"active": True}, True),
            ({"name": {}, "active": False}, True),
            ({"name": {"formatted": "Ignored", "givenName": " "}, "active": True}, False),
        ]
        for fields, formatted in cases:
            with self.subTest(fields=fields, formatted=formatted):
                with self.mock_name_formatted_included(formatted):
                    result = self.client_post(
                        "/scim/v2/Users",
                        {**base_payload, **fields},
                        content_type="application/json",
                        **self.scim_headers(),
                    )
                self.assertEqual(result.status_code, 400)
                self.assertEqual(
                    orjson.loads(result.content),
                    {
                        "schemas": ["urn:ietf:params:scim:api:messages:2.0:Error"],
                        "detail": "Must specify name.formatted, name.givenName or name.familyName when creating a new user",
                        "status": 400,
                    },
                )

    def test_post_requires_active_true(self) -> None:
        base_payload = {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
            "userName": self.example_user("hamlet").delivery_email,
            "name": {"formatted": "New User", "givenName": "New", "familyName": "User"},
        }

        cases: list[tuple[dict[str, object], str]] = [
            ({}, "New user must have active=True"),
            ({"active": False}, "New user must have active=True"),
            ({"active": False, "role": "unknown-role"}, "New user must have active=True"),
            ({"active": None}, '"active" should be of type "bool". Got type "NoneType"'),
        ]
        for fields, detail in cases:
            with self.subTest(fields=fields):
                result = self.client_post(
                    "/scim/v2/Users",
                    {**base_payload, **fields},
                    content_type="application/json",
                    **self.scim_headers(),
                )
                self.assertEqual(result.status_code, 400)
                self.assertEqual(
                    orjson.loads(result.content),
                    {
                        "schemas": ["urn:ietf:params:scim:api:messages:2.0:Error"],
                        "detail": detail,
                        "status": 400,
                    },
                )

    def test_post_email_domain_not_allow(self) -> None:
        realm = get_realm("zulip")
        realm.emails_restricted_to_domains = True
        realm.save(update_fields=["emails_restricted_to_domains"])
        RealmDomain.objects.filter(realm=realm).delete()
        RealmDomain.objects.create(realm=realm, domain="approved.example")

        existing = self.example_user("hamlet").delivery_email
        payload = {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
            "name": {"formatted": "New User", "givenName": "New", "familyName": "User"},
            "active": True,
        }
        original_count = UserProfile.objects.count()
        audit_id = RealmAuditLog.objects.latest("id").id

        for address, detail in [
            ("newuser@acme.com", "This email domain isn't allowed in this organization."),
            (existing, "This email domain isn't allowed in this organization."),
            ("newuser+tag@approved.example", "Email address can't contain + characters."),
            ("newuser+tag@acme.com", "Email address can't contain + characters."),
        ]:
            with self.subTest(address=address):
                result = self.client_post(
                    "/scim/v2/Users",
                    {**payload, "userName": address},
                    content_type="application/json",
                    **self.scim_headers(),
                )
                self.assertEqual(result.status_code, 400)
                self.assertEqual(
                    orjson.loads(result.content),
                    {
                        "schemas": ["urn:ietf:params:scim:api:messages:2.0:Error"],
                        "detail": detail,
                        "status": 400,
                    },
                )

        RealmDomain.objects.create(realm=realm, domain=existing.split("@")[1])
        result = self.client_post(
            "/scim/v2/Users",
            {**payload, "userName": existing.upper()},
            content_type="application/json",
            **self.scim_headers(),
        )
        self.assert_uniqueness_error(result, f"['{existing.upper()} already has an account']")
        self.assertEqual(UserProfile.objects.count(), original_count)
        self.assertFalse(RealmAuditLog.objects.filter(id__gt=audit_id).exists())

    def test_post_email_allowed_subdomain(self) -> None:
        self.realm.emails_restricted_to_domains = True
        self.realm.disallow_disposable_email_addresses = True
        self.realm.save(
            update_fields=["emails_restricted_to_domains", "disallow_disposable_email_addresses"]
        )
        RealmDomain.objects.create(
            realm=self.realm, domain="approved.example", allow_subdomains=True
        )
        payload = {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
            "userName": "NewUser@Nested.Approved.Example",
            "name": {"formatted": "New User"},
            "active": True,
        }

        result = self.client_post(
            "/scim/v2/Users", payload, content_type="application/json", **self.scim_headers()
        )

        self.assertEqual(result.status_code, 201)
        user = UserProfile.objects.get(
            realm=self.realm, delivery_email="NewUser@nested.approved.example"
        )
        self.assertEqual(user.role, UserProfile.ROLE_MEMBER)
        self.assertFalse(user.has_usable_password())
        self.assertEqual(orjson.loads(result.content), self.generate_user_schema(user))

    def test_post_disposable_email_domain(self) -> None:
        self.realm.emails_restricted_to_domains = False
        self.realm.disallow_disposable_email_addresses = True
        self.realm.save(
            update_fields=["emails_restricted_to_domains", "disallow_disposable_email_addresses"]
        )
        self.assertTrue(is_disposable_domain("MAILINATOR.COM"))
        self.assertFalse(is_disposable_domain("airsi.de"))
        existing = self.example_user("hamlet")
        existing.delivery_email = "registered@mailinator.com"
        existing.save(update_fields=["delivery_email"])
        payload = {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
            "name": {"formatted": "New User"},
            "active": True,
        }
        user_count = UserProfile.objects.count()
        audit_id = RealmAuditLog.objects.latest("id").id

        for address in ("REGISTERED@MAILINATOR.COM", "newuser+tag@mailinator.com"):
            with self.subTest(address=address):
                result = self.client_post(
                    "/scim/v2/Users",
                    {**payload, "userName": address},
                    content_type="application/json",
                    **self.scim_headers(),
                )
                self.assertEqual(result.status_code, 400)
                self.assertEqual(
                    orjson.loads(result.content)["detail"],
                    "Disposable email domains are not allowed for this realm.",
                )
        self.assertEqual(UserProfile.objects.count(), user_count)
        self.assertFalse(RealmAuditLog.objects.filter(id__gt=audit_id).exists())

        result = self.client_post(
            "/scim/v2/Users",
            {**payload, "userName": "scim-domain-override@AIRSI.DE"},
            content_type="application/json",
            **self.scim_headers(),
        )
        self.assertEqual(result.status_code, 201)
        self.assertEqual(orjson.loads(result.content)["userName"], "scim-domain-override@airsi.de")

    def test_post_preserves_plus_address_tags(self) -> None:
        self.realm.emails_restricted_to_domains = False
        payload = {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
            "name": {"formatted": "New User"},
            "active": True,
        }
        original_count = UserProfile.objects.count()

        for disposable_policy, tag in [(False, "news"), (True, "alerts")]:
            with self.subTest(disposable_policy=disposable_policy):
                self.realm.disallow_disposable_email_addresses = disposable_policy
                self.realm.save(
                    update_fields=[
                        "emails_restricted_to_domains",
                        "disallow_disposable_email_addresses",
                    ]
                )
                address = f"SCIM.User+{tag}@EXAMPLE.ORG"
                expected_address = f"SCIM.User+{tag}@example.org"
                result = self.client_post(
                    "/scim/v2/Users",
                    {**payload, "userName": address},
                    content_type="application/json",
                    **self.scim_headers(),
                )
                self.assertEqual(result.status_code, 201)
                self.assertEqual(orjson.loads(result.content)["userName"], expected_address)
                self.assertTrue(
                    UserProfile.objects.filter(
                        realm=self.realm, delivery_email=expected_address
                    ).exists()
                )

        last_audit_id = RealmAuditLog.objects.latest("id").id
        duplicate = "scim.user+NEWS@EXAMPLE.ORG"
        result = self.client_post(
            "/scim/v2/Users",
            {**payload, "userName": duplicate},
            content_type="application/json",
            **self.scim_headers(),
        )
        self.assert_uniqueness_error(result, f"['{duplicate} already has an account']")
        self.assertEqual(UserProfile.objects.count(), original_count + 2)
        self.assertFalse(RealmAuditLog.objects.filter(id__gt=last_audit_id).exists())

    def test_post_to_try_creating_new_user_on_different_subdomain(self) -> None:
        # A payload for creating a new user with the specified details.
        payload = {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
            "userName": "newuser@acme.com",
            "name": {"formatted": "New User", "givenName": "New", "familyName": "User"},
            "active": True,
        }

        # Now we make the SCIM request to a different subdomain than our credentials
        # are configured for. Unauthorized is the expected response.
        result = self.client_post(
            "/scim/v2/Users",
            payload,
            content_type="application/json",
            subdomain="lear",
            **self.scim_headers(),
        )
        self.assertEqual(result.status_code, 401)

    def test_delete(self) -> None:
        hamlet = self.example_user("hamlet")
        result = self.client_delete(f"/scim/v2/Users/{hamlet.id}", {}, **self.scim_headers())

        expected_response_schema = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:Error"],
            "detail": 'DELETE operation not supported. Use PUT or PATCH to modify the "active" attribute instead.',
            "status": 400,
        }

        self.assertEqual(result.status_code, 400)
        output_data = orjson.loads(result.content)
        self.assertEqual(output_data, expected_response_schema)

    def test_put_change_email_and_name(self) -> None:
        hamlet = self.example_user("hamlet")
        # PUT replaces all specified attributes of the user. Thus,
        # this payload will replace hamlet's account details with the new ones,
        # as specified.
        payload = {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
            "id": hamlet.id,
            "userName": "bjensen@zulip.com",
            "name": {
                "formatted": "Ms. Barbara J Jensen III",
                "familyName": "Jensen",
                "givenName": "Barbara",
                "middleName": "Jane",
            },
        }
        result = self.json_put(f"/scim/v2/Users/{hamlet.id}", payload, **self.scim_headers())
        self.assertEqual(result.status_code, 200)

        hamlet.refresh_from_db()
        self.assertEqual(hamlet.delivery_email, "bjensen@zulip.com")
        self.assertEqual(hamlet.full_name, "Ms. Barbara J Jensen III")

        output_data = orjson.loads(result.content)
        expected_response_schema = self.generate_user_schema(hamlet)
        self.assertEqual(output_data, expected_response_schema)

    def test_put_changes_name_before_public_delivery_email(self) -> None:
        user = self.example_user("hamlet")
        do_deactivate_user(user, acting_user=None)
        user.email_address_visibility = UserProfile.EMAIL_ADDRESS_VISIBILITY_EVERYONE
        user.avatar_source = UserProfile.AVATAR_FROM_JDENTICON
        user.save(update_fields=["email_address_visibility", "avatar_source"])
        last_audit_id = RealmAuditLog.objects.latest("id").id
        new_email = "hamlet_changed@zulip.com"
        new_name = "New Name"
        payload = {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
            "userName": new_email,
            "name": {"formatted": new_name},
        }

        with self.capture_send_event_calls(expected_num_events=3) as events:
            response = self.json_put(f"/scim/v2/Users/{user.id}", payload, **self.scim_headers())

        self.assertEqual(response.status_code, 200)
        user.refresh_from_db()
        self.assertEqual(user.full_name, new_name)
        self.assertEqual(user.delivery_email, new_email)
        self.assertEqual(user.email, new_email)
        self.assertEqual(
            [notice["event"]["person"] for notice in events],
            [
                {"user_id": user.id, "full_name": new_name},
                {"user_id": user.id, "delivery_email": new_email},
                {"user_id": user.id, "new_email": new_email},
            ],
        )
        self.assertEqual(
            list(
                RealmAuditLog.objects.filter(modified_user=user, id__gt=last_audit_id)
                .order_by("id")
                .values_list("event_type", "acting_user_id")
            ),
            [
                (AuditLogEventType.USER_FULL_NAME_CHANGED, None),
                (AuditLogEventType.USER_EMAIL_CHANGED, None),
            ],
        )

    def test_put_change_name_only(self) -> None:
        hamlet = self.example_user("hamlet")
        hamlet_email = hamlet.delivery_email
        # This payload specified hamlet's current email to not change this attribute,
        # and only alters the name.
        payload = {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
            "id": hamlet.id,
            "userName": hamlet_email,
            "name": {
                "formatted": "Ms. Barbara J Jensen III",
                "familyName": "Jensen",
                "givenName": "Barbara",
                "middleName": "Jane",
            },
        }
        result = self.json_put(f"/scim/v2/Users/{hamlet.id}", payload, **self.scim_headers())
        self.assertEqual(result.status_code, 200)

        hamlet.refresh_from_db()
        self.assertEqual(hamlet.delivery_email, hamlet_email)
        self.assertEqual(hamlet.full_name, "Ms. Barbara J Jensen III")

        output_data = orjson.loads(result.content)
        expected_response_schema = self.generate_user_schema(hamlet)
        self.assertEqual(output_data, expected_response_schema)

    def test_put_email_exists(self) -> None:
        hamlet = self.example_user("hamlet")
        cordelia = self.example_user("cordelia")
        # This payload will attempt to change hamlet's email to cordelia's email.
        # That would violate email uniqueness of course, so should fail.
        payload = {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
            "id": hamlet.id,
            "userName": cordelia.delivery_email,
            "name": {
                "formatted": "Ms. Barbara J Jensen III",
                "familyName": "Jensen",
                "givenName": "Barbara",
                "middleName": "Jane",
            },
        }
        result = self.json_put(f"/scim/v2/Users/{hamlet.id}", payload, **self.scim_headers())
        self.assert_uniqueness_error(
            result, f"['{cordelia.delivery_email} already has an account']"
        )

    def test_patch_email_conflict_rolls_back_earlier_name(self) -> None:
        user = self.example_user("hamlet")
        existing = self.example_user("cordelia")
        do_deactivate_user(user, acting_user=None)
        audit_id = RealmAuditLog.objects.latest("id").id
        path = f"/scim/v2/Users/{user.id}"
        cases = [
            (
                existing.delivery_email.upper(),
                f"['{existing.delivery_email.upper()} already has an account']",
            ),
            (user.delivery_email.upper(), "['Account has been deactivated.']"),
        ]
        for email, message in cases:
            with self.subTest(email=email):
                payload = {
                    "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
                    "Operations": [
                        {"op": "replace", "path": "name.formatted", "value": "Transient name"},
                        {"op": "replace", "path": "userName", "value": email},
                    ],
                }
                result = self.json_patch(path, payload, **self.scim_headers())
                self.assert_uniqueness_error(result, message)
                saved = UserProfile.objects.get(id=user.id)
                self.assertEqual(saved.full_name, user.full_name)
                self.assertEqual(saved.delivery_email, user.delivery_email)
                self.assertFalse(RealmAuditLog.objects.filter(id__gt=audit_id).exists())

    def test_put_round_trips_user_document_with_current_role(self) -> None:
        user = self.example_user("hamlet")
        path = f"/scim/v2/Users/{user.id}"
        response = self.client_get(path, **self.scim_headers())
        self.assertEqual(response.status_code, 200)
        payload = orjson.loads(response.content)
        self.assertEqual(payload["role"], "member")
        payload["userName"] = "hamlet_roundtrip@zulip.com"
        last_audit_id = RealmAuditLog.objects.latest("id").id

        response = self.json_put(path, payload, **self.scim_headers())

        self.assertEqual(response.status_code, 200)
        user.refresh_from_db()
        self.assertEqual(user.role, UserProfile.ROLE_MEMBER)
        self.assertEqual(user.delivery_email, payload["userName"])
        self.assertEqual(orjson.loads(response.content), self.generate_user_schema(user))
        audit = RealmAuditLog.objects.get(modified_user=user, id__gt=last_audit_id)
        self.assertEqual(audit.event_type, AuditLogEventType.USER_EMAIL_CHANGED)

    def test_put_change_user_role(self) -> None:
        hamlet = self.example_user("hamlet")
        hamlet_email = hamlet.delivery_email
        self.assertEqual(hamlet.role, UserProfile.ROLE_MEMBER)

        # This payload changes hamlet's role to administrator.
        payload = {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
            "id": hamlet.id,
            "userName": hamlet_email,
            "role": "administrator",
        }
        result = self.json_put(f"/scim/v2/Users/{hamlet.id}", payload, **self.scim_headers())
        self.assertEqual(result.status_code, 200)

        hamlet.refresh_from_db()
        self.assertEqual(hamlet.role, UserProfile.ROLE_REALM_ADMINISTRATOR)

        output_data = orjson.loads(result.content)
        expected_response_schema = self.generate_user_schema(hamlet)
        self.assertEqual(output_data, expected_response_schema)

    def test_put_change_fails_atomically(self) -> None:
        """
        If one of the changes requested in a SCIM update fails partway
        through, none of the other changes in that same request should
        be persisted either.
        """
        hamlet = self.example_user("hamlet")
        original_email = hamlet.delivery_email
        self.assertEqual(hamlet.role, UserProfile.ROLE_MEMBER)

        # This payload changes both the email and the role. We simulate
        # the role change failing after the email change has already run,
        # to verify the email change gets rolled back too.
        payload = {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
            "id": hamlet.id,
            "userName": "bjensen@zulip.com",
            "role": "administrator",
        }
        with (
            mock.patch(
                "zerver.lib.scim.do_change_user_role", side_effect=Exception("simulated failure")
            ),
            self.assertLogs("django_scim.views", "ERROR") as mock_scim_logger,
            self.assertLogs("django.request", "ERROR"),
        ):
            result = self.json_put(f"/scim/v2/Users/{hamlet.id}", payload, **self.scim_headers())
        self.assertEqual(result.status_code, 500)
        self.assertIn("simulated failure", mock_scim_logger.output[0])

        hamlet.refresh_from_db()
        self.assertEqual(hamlet.delivery_email, original_email)
        self.assertEqual(hamlet.role, UserProfile.ROLE_MEMBER)

    def test_put_deactivate_reactivate_user(self) -> None:
        hamlet = self.example_user("hamlet")
        # This payload flips the active attribute to deactivate the user.
        payload = {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
            "id": hamlet.id,
            "userName": hamlet.delivery_email,
            "active": False,
        }
        result = self.json_put(f"/scim/v2/Users/{hamlet.id}", payload, **self.scim_headers())
        self.assertEqual(result.status_code, 200)

        hamlet.refresh_from_db()
        self.assertEqual(hamlet.is_active, False)

        # We modify the active attribute in the payload to cause reactivation of the user.
        payload["active"] = True
        result = self.json_put(f"/scim/v2/Users/{hamlet.id}", payload, **self.scim_headers())
        self.assertEqual(result.status_code, 200)

        hamlet.refresh_from_db()
        self.assertEqual(hamlet.is_active, True)

    def test_patch_with_path(self) -> None:
        hamlet = self.example_user("hamlet")
        # Payload for a PATCH request to change the user's email to the specified value.
        payload = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            "Operations": [{"op": "replace", "path": "userName", "value": "hamlet_new@zulip.com"}],
        }

        result = self.json_patch(f"/scim/v2/Users/{hamlet.id}", payload, **self.scim_headers())
        self.assertEqual(result.status_code, 200)

        hamlet.refresh_from_db()
        self.assertEqual(hamlet.delivery_email, "hamlet_new@zulip.com")

        output_data = orjson.loads(result.content)
        expected_response_schema = self.generate_user_schema(hamlet)
        self.assertEqual(output_data, expected_response_schema)

        # Multiple operations:
        # This payload changes the user's email and name to the specified values.
        payload = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            "Operations": [
                {"op": "replace", "path": "userName", "value": "hamlet_new2@zulip.com"},
                {"op": "replace", "path": "name.formatted", "value": "New Name"},
            ],
        }
        result = self.json_patch(f"/scim/v2/Users/{hamlet.id}", payload, **self.scim_headers())
        self.assertEqual(result.status_code, 200)

        hamlet.refresh_from_db()
        self.assertEqual(hamlet.full_name, "New Name")
        self.assertEqual(hamlet.delivery_email, "hamlet_new2@zulip.com")

        output_data = orjson.loads(result.content)
        expected_response_schema = self.generate_user_schema(hamlet)
        self.assertEqual(output_data, expected_response_schema)

    def test_patch_without_path(self) -> None:
        """
        PATCH requests can also specify Operations in a different form,
        without specifying the "path" op attribute and instead specifying
        the user attribute to modify in the "value" dict.
        """

        hamlet = self.example_user("hamlet")
        # This payload changes the user's email to the specified value.
        payload = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            "Operations": [{"op": "replace", "value": {"userName": "hamlet_new@zulip.com"}}],
        }

        result = self.json_patch(f"/scim/v2/Users/{hamlet.id}", payload, **self.scim_headers())
        self.assertEqual(result.status_code, 200)

        hamlet.refresh_from_db()
        self.assertEqual(hamlet.delivery_email, "hamlet_new@zulip.com")

        output_data = orjson.loads(result.content)
        expected_response_schema = self.generate_user_schema(hamlet)
        self.assertEqual(output_data, expected_response_schema)

    def test_patch_public_delivery_email(self) -> None:
        user = self.example_user("hamlet")
        user.email_address_visibility = UserProfile.EMAIL_ADDRESS_VISIBILITY_EVERYONE
        user.avatar_source = UserProfile.AVATAR_FROM_JDENTICON
        user.save(update_fields=["email_address_visibility", "avatar_source"])
        original_email = user.delivery_email
        last_audit_id = RealmAuditLog.objects.latest("id").id
        new_email = "hamlet_changed@zulip.com"
        payload = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            "Operations": [{"op": "replace", "value": {"userName": new_email}}],
        }

        with self.capture_send_event_calls(expected_num_events=2) as events:
            response = self.json_patch(f"/scim/v2/Users/{user.id}", payload, **self.scim_headers())

        self.assertEqual(response.status_code, 200)
        user.refresh_from_db()
        self.assertEqual(user.delivery_email, new_email)
        self.assertEqual(user.email, new_email)
        self.assertEqual(orjson.loads(response.content), self.generate_user_schema(user))
        self.assertEqual(
            [notice["event"] for notice in events],
            [
                {
                    "type": "realm_user",
                    "op": "update",
                    "person": {"user_id": user.id, field: new_email},
                }
                for field in ("delivery_email", "new_email")
            ],
        )
        audit = RealmAuditLog.objects.get(modified_user=user, id__gt=last_audit_id)
        self.assertEqual(audit.event_type, AuditLogEventType.USER_EMAIL_CHANGED)
        self.assertIsNone(audit.acting_user_id)
        self.assertEqual(
            audit.extra_data,
            {RealmAuditLog.OLD_VALUE: original_email, RealmAuditLog.NEW_VALUE: new_email},
        )

    def test_patch_delivery_email_updates_gravatar_before_public_email(self) -> None:
        user = self.example_user("hamlet")
        do_change_user_setting(
            user,
            "email_address_visibility",
            UserProfile.EMAIL_ADDRESS_VISIBILITY_EVERYONE,
            acting_user=user,
        )
        user.avatar_source = UserProfile.AVATAR_FROM_GRAVATAR
        user.save(update_fields=["avatar_source"])
        original_version = user.avatar_version
        new_email = "Hamlet_Avatar@zulip.com"
        payload = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            "Operations": [{"op": "replace", "path": "userName", "value": new_email}],
        }

        with (
            self.settings(ENABLE_GRAVATAR=True, GRAVATAR_REALM_OVERRIDE={}),
            self.capture_send_event_calls(expected_num_events=3) as events,
        ):
            response = self.json_patch(f"/scim/v2/Users/{user.id}", payload, **self.scim_headers())
            user.refresh_from_db()
            small_avatar = avatar_url(user)
            medium_avatar = avatar_url(user, medium=True)

        self.assertEqual(response.status_code, 200)
        self.assertEqual(user.delivery_email, new_email)
        self.assertEqual(user.email, new_email)
        self.assertEqual(user.avatar_version, original_version)
        self.assertEqual(
            [notice["event"]["person"] for notice in events],
            [
                {"user_id": user.id, "delivery_email": new_email},
                {
                    "user_id": user.id,
                    "avatar_source": UserProfile.AVATAR_FROM_GRAVATAR,
                    "avatar_version": original_version,
                    "avatar_url": small_avatar,
                    "avatar_url_medium": medium_avatar,
                },
                {"user_id": user.id, "new_email": new_email},
            ],
        )

    def test_patch_delivery_email_with_restricted_profile_access(self) -> None:
        user = self.example_user("hamlet")
        sharing_guest = self.example_user("cordelia")
        other_guest = self.example_user("othello")
        guests = [sharing_guest, other_guest]
        UserProfile.objects.filter(id__in=[guest.id for guest in guests]).update(
            role=UserProfile.ROLE_GUEST
        )
        Subscription.objects.filter(user_profile__in=[user, *guests]).update(active=False)
        channel = self.make_stream("scim-profile-viewers")
        self.subscribe(user, channel.name)
        self.subscribe(sharing_guest, channel.name)
        members = NamedUserGroup.objects.get(name=SystemGroups.MEMBERS, realm=self.realm)
        do_change_realm_permission_group_setting(
            self.realm, "can_access_all_users_group", members, acting_user=None
        )
        do_change_user_setting(
            user,
            "email_address_visibility",
            UserProfile.EMAIL_ADDRESS_VISIBILITY_EVERYONE,
            acting_user=user,
        )
        user.avatar_source = UserProfile.AVATAR_FROM_JDENTICON
        user.save(update_fields=["avatar_source"])
        do_deactivate_user(user, acting_user=None)
        new_email = "hamlet_restricted@zulip.com"
        payload = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            "Operations": [{"op": "replace", "path": "userName", "value": new_email}],
        }

        with self.capture_send_event_calls(expected_num_events=2) as events:
            response = self.json_patch(f"/scim/v2/Users/{user.id}", payload, **self.scim_headers())

        self.assertEqual(response.status_code, 200)
        non_guests = (
            self.realm.get_active_users()
            .exclude(role=UserProfile.ROLE_GUEST)
            .values_list("id", flat=True)
        )
        active_viewers = [*non_guests, sharing_guest.id]
        self.assertCountEqual(events[0]["users"], active_viewers)
        self.assertCountEqual(events[1]["users"], [*active_viewers, user.id])
        self.assertEqual(
            [notice["event"]["person"] for notice in events],
            [
                {"user_id": user.id, "delivery_email": new_email},
                {"user_id": user.id, "new_email": new_email},
            ],
        )

    def test_patch_private_delivery_email(self) -> None:
        user = self.example_user("hamlet")
        user.avatar_source = UserProfile.AVATAR_FROM_JDENTICON
        user.save(update_fields=["avatar_source"])
        do_change_user_setting(
            user,
            "email_address_visibility",
            UserProfile.EMAIL_ADDRESS_VISIBILITY_ADMINS,
            acting_user=user,
        )
        private_profile_email = user.email
        original_email = user.delivery_email
        self.assertNotEqual(private_profile_email, original_email)
        last_audit_id = RealmAuditLog.objects.latest("id").id
        new_email = "hamlet_private@zulip.com"
        payload = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            "Operations": [{"op": "replace", "path": "userName", "value": new_email}],
        }

        with self.capture_send_event_calls(expected_num_events=1) as events:
            response = self.json_patch(f"/scim/v2/Users/{user.id}", payload, **self.scim_headers())

        self.assertEqual(response.status_code, 200)
        user.refresh_from_db()
        self.assertEqual(user.delivery_email, new_email)
        self.assertEqual(user.email, private_profile_email)
        self.assertEqual(orjson.loads(response.content), self.generate_user_schema(user))
        admin_ids = (
            self.realm.get_active_users()
            .filter(role__in=[UserProfile.ROLE_REALM_OWNER, UserProfile.ROLE_REALM_ADMINISTRATOR])
            .values_list("id", flat=True)
        )
        self.assertCountEqual(events[0]["users"], [user.id, *admin_ids])
        self.assertEqual(
            events[0]["event"],
            {
                "type": "realm_user",
                "op": "update",
                "person": {"user_id": user.id, "delivery_email": new_email},
            },
        )
        audit = RealmAuditLog.objects.get(modified_user=user, id__gt=last_audit_id)
        self.assertEqual(audit.event_type, AuditLogEventType.USER_EMAIL_CHANGED)
        self.assertIsNone(audit.acting_user_id)
        self.assertEqual(
            audit.extra_data,
            {RealmAuditLog.OLD_VALUE: original_email, RealmAuditLog.NEW_VALUE: new_email},
        )

    def test_patch_delivery_email_uses_realm_domain_policy(self) -> None:
        user = self.example_user("hamlet")
        self.realm.emails_restricted_to_domains = True
        self.realm.disallow_disposable_email_addresses = True
        self.realm.save(
            update_fields=["emails_restricted_to_domains", "disallow_disposable_email_addresses"]
        )
        RealmDomain.objects.create(realm=self.realm, domain="mailinator.com", allow_subdomains=True)
        RealmDomain.objects.create(realm=self.realm, domain="example.org", allow_subdomains=False)
        path = f"/scim/v2/Users/{user.id}"

        def patch_status(email: str) -> int:
            return self.json_patch(
                path,
                {
                    "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
                    "Operations": [{"op": "replace", "path": "userName", "value": email}],
                },
                **self.scim_headers(),
            ).status_code

        new_email = "allowed@Sub.Mailinator.com"
        self.assertEqual(patch_status(new_email), 200)
        for rejected in (
            "denied@notmailinator.com",
            "denied@sub.example.org",
            "denied+x@example.org",
        ):
            with self.subTest(email=rejected):
                self.assertEqual(patch_status(rejected), 400)
                user.refresh_from_db()
                self.assertEqual(user.delivery_email, new_email)

    def test_patch_email_domain_rejection_rolls_back_earlier_name(self) -> None:
        user = self.example_user("hamlet")
        do_deactivate_user(user, acting_user=None)
        self.realm.disallow_disposable_email_addresses = True
        self.realm.save(update_fields=["disallow_disposable_email_addresses"])
        RealmDomain.objects.create(realm=self.realm, domain="approved.example")
        audit_id = RealmAuditLog.objects.latest("id").id

        for restricted, email, detail in [
            (
                True,
                "rejected@outside.example",
                "This email domain isn't allowed in this organization.",
            ),
            (True, "rejected+tag@outside.example", "Email address can't contain + characters."),
            (
                False,
                "rejected@MAILINATOR.COM",
                "Disposable email domains are not allowed for this realm.",
            ),
        ]:
            with self.subTest(email=email):
                self.realm.emails_restricted_to_domains = restricted
                self.realm.save(update_fields=["emails_restricted_to_domains"])
                result = self.json_patch(
                    f"/scim/v2/Users/{user.id}",
                    {
                        "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
                        "Operations": [
                            {"op": "replace", "path": "name.formatted", "value": "Transient name"},
                            {"op": "replace", "path": "userName", "value": email},
                        ],
                    },
                    **self.scim_headers(),
                )
                self.assertEqual(result.status_code, 400)
                self.assertEqual(orjson.loads(result.content)["detail"], detail)
                saved = UserProfile.objects.get(id=user.id)
                self.assertEqual(saved.full_name, user.full_name)
                self.assertEqual(saved.delivery_email, user.delivery_email)
                self.assertFalse(RealmAuditLog.objects.filter(id__gt=audit_id).exists())

    def test_patch_rename_before_reactivating_user(self) -> None:
        hamlet = self.example_user("hamlet")
        do_deactivate_user(hamlet, acting_user=None)
        self.assertFalse(hamlet.is_active)
        last_audit_id = RealmAuditLog.objects.latest("id").id
        payload = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            "Operations": [
                {"op": "replace", "path": "name.formatted", "value": "New Name"},
                {"op": "replace", "path": "active", "value": True},
            ],
        }
        result = self.json_patch(f"/scim/v2/Users/{hamlet.id}", payload, **self.scim_headers())
        self.assertEqual(result.status_code, 200)
        hamlet.refresh_from_db()
        self.assertEqual(hamlet.full_name, "New Name")
        self.assertTrue(hamlet.is_active)
        self.assertEqual(orjson.loads(result.content), self.generate_user_schema(hamlet))
        self.assertEqual(
            list(
                RealmAuditLog.objects.filter(
                    realm=self.realm, modified_user=hamlet, id__gt=last_audit_id
                )
                .order_by("id")
                .values_list("event_type", "acting_user_id")
            ),
            [
                (AuditLogEventType.USER_FULL_NAME_CHANGED, None),
                (AuditLogEventType.USER_REACTIVATED, None),
            ],
        )

    def test_patch_applies_email_name_and_reactivation_in_order(self) -> None:
        user = self.example_user("hamlet")
        do_deactivate_user(user, acting_user=None)
        last_audit_id = RealmAuditLog.objects.latest("id").id
        payload = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            "Operations": [
                {
                    "op": "replace",
                    "value": {
                        "userName": "hamlet_renamed@zulip.com",
                        "name.formatted": "Renamed Hamlet",
                        "active": True,
                    },
                }
            ],
        }
        response = self.json_patch(f"/scim/v2/Users/{user.id}", payload, **self.scim_headers())
        self.assertEqual(response.status_code, 200)
        user.refresh_from_db()
        self.assertTrue(user.is_active)
        self.assertEqual(user.full_name, "Renamed Hamlet")
        self.assertEqual(user.delivery_email, "hamlet_renamed@zulip.com")
        self.assertEqual(
            list(
                RealmAuditLog.objects.filter(modified_user=user, id__gt=last_audit_id)
                .order_by("id")
                .values_list("event_type", flat=True)
            ),
            [
                AuditLogEventType.USER_EMAIL_CHANGED,
                AuditLogEventType.USER_FULL_NAME_CHANGED,
                AuditLogEventType.USER_REACTIVATED,
            ],
        )

    def test_patch_reactivates_before_changing_delivery_email(self) -> None:
        user = self.example_user("hamlet")
        do_deactivate_user(user, acting_user=None)
        last_audit_id = RealmAuditLog.objects.latest("id").id
        new_email = "hamlet_reactivated@zulip.com"
        payload = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            "Operations": [{"op": "replace", "value": {"active": True, "userName": new_email}}],
        }
        response = self.json_patch(f"/scim/v2/Users/{user.id}", payload, **self.scim_headers())
        self.assertEqual(response.status_code, 200)
        user.refresh_from_db()
        self.assertTrue(user.is_active)
        self.assertEqual(user.delivery_email, new_email)
        self.assertEqual(
            list(
                RealmAuditLog.objects.filter(modified_user=user, id__gt=last_audit_id)
                .order_by("id")
                .values_list("event_type", flat=True)
            ),
            [AuditLogEventType.USER_REACTIVATED, AuditLogEventType.USER_EMAIL_CHANGED],
        )

    def test_pathless_patch_applies_attributes_in_request_order(self) -> None:
        rename = AuditLogEventType.USER_FULL_NAME_CHANGED
        reactivate = AuditLogEventType.USER_REACTIVATED
        for username, attributes, expected in (
            ("hamlet", {"name.formatted": "New Name", "active": True}, [rename, reactivate]),
            ("cordelia", {"active": True, "name.formatted": "New Name"}, [reactivate, rename]),
        ):
            with self.subTest(username=username):
                user = self.example_user(username)
                do_deactivate_user(user, acting_user=None)
                last_audit_id = RealmAuditLog.objects.latest("id").id
                result = self.json_patch(
                    f"/scim/v2/Users/{user.id}",
                    {
                        "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
                        "Operations": [{"op": "replace", "value": attributes}],
                    },
                    **self.scim_headers(),
                )
                self.assertEqual(result.status_code, 200)
                user.refresh_from_db()
                self.assertEqual(user.full_name, "New Name")
                self.assertTrue(user.is_active)
                self.assertEqual(orjson.loads(result.content), self.generate_user_schema(user))
                self.assertEqual(
                    list(
                        RealmAuditLog.objects.filter(modified_user=user, id__gt=last_audit_id)
                        .order_by("id")
                        .values_list("event_type", flat=True)
                    ),
                    expected,
                )

    def test_patch_deactivate_before_renaming_user(self) -> None:
        for username, operations in (
            (
                "hamlet",
                [
                    {"op": "replace", "path": "active", "value": False},
                    {"op": "replace", "path": "name.formatted", "value": "New Name"},
                ],
            ),
            (
                "cordelia",
                [{"op": "replace", "value": {"active": False, "name.formatted": "New Name"}}],
            ),
        ):
            with self.subTest(username=username):
                user = self.example_user(username)
                messages = UserMessage.objects.filter(user_profile=user)
                initial_messages = messages.count()
                last_audit_id = RealmAuditLog.objects.latest("id").id
                result = self.json_patch(
                    f"/scim/v2/Users/{user.id}",
                    {
                        "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
                        "Operations": operations,
                    },
                    **self.scim_headers(),
                )
                self.assertEqual(result.status_code, 200)
                user.refresh_from_db()
                self.assertFalse(user.is_active)
                self.assertEqual(user.full_name, "New Name")
                self.assertEqual(messages.count(), initial_messages)
                self.assertEqual(
                    list(
                        RealmAuditLog.objects.filter(modified_user=user, id__gt=last_audit_id)
                        .order_by("id")
                        .values_list("event_type", flat=True)
                    ),
                    [
                        AuditLogEventType.USER_DEACTIVATED,
                        AuditLogEventType.USER_FULL_NAME_CHANGED,
                    ],
                )

    def test_patch_change_user_role(self) -> None:
        hamlet = self.example_user("hamlet")
        # Payload for a PATCH request to change hamlet's role to administrator.
        payload = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            "Operations": [{"op": "replace", "path": "role", "value": "administrator"}],
        }

        result = self.json_patch(f"/scim/v2/Users/{hamlet.id}", payload, **self.scim_headers())
        self.assertEqual(result.status_code, 200)

        hamlet.refresh_from_db()
        self.assertEqual(hamlet.role, UserProfile.ROLE_REALM_ADMINISTRATOR)

    def test_patch_active_role_sends_private_notice_before_group_events(self) -> None:
        user = do_create_user(
            "active-scim-administrator@example.org",
            None,
            self.realm,
            "Active SCIM Administrator",
            role=UserProfile.ROLE_REALM_ADMINISTRATOR,
            acting_user=None,
        )
        with self.capture_send_event_calls(expected_num_events=4) as events:
            response = self.json_patch(
                f"/scim/v2/Users/{user.id}",
                {
                    "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
                    "Operations": [{"op": "replace", "path": "role", "value": "owner"}],
                },
                **self.scim_headers(),
            )
        self.assertEqual(response.status_code, 200)
        self.assertEqual(
            [notice["event"]["type"] for notice in events],
            ["realm_user", "message", "user_group", "user_group"],
        )
        self.assertEqual(
            [notice["event"]["op"] for notice in events[2:]],
            ["remove_members", "add_members"],
        )
        notice = (
            UserMessage.objects.select_related("message__sender")
            .get(user_profile=user, message_id=events[1]["event"]["message"])
            .message
        )
        self.assertEqual(notice.sender.email, settings.NOTIFICATION_BOT)
        self.assertEqual(
            notice.content,
            "The following changes have been made to your account.\n"
            "- **Old role:** Organization administrator\n"
            "- **New role:** Organization owner",
        )
        user.refresh_from_db()
        self.assertEqual(user.role, UserProfile.ROLE_REALM_OWNER)
        self.assertTrue(user.is_active)

    def test_patch_active_role_notice_uses_request_and_profile_languages(self) -> None:
        user = do_create_user(
            "localized-scim-administrator@example.org",
            None,
            self.realm,
            "Localized SCIM Administrator",
            role=UserProfile.ROLE_REALM_ADMINISTRATOR,
            default_language="es",
            acting_user=None,
        )
        with self.capture_send_event_calls(expected_num_events=4) as events:
            response = self.json_patch(
                f"/scim/v2/Users/{user.id}",
                {
                    "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
                    "Operations": [{"op": "replace", "path": "role", "value": "owner"}],
                },
                HTTP_ACCEPT_LANGUAGE="fr",
                **self.scim_headers(),
            )
        self.assertEqual(response.status_code, 200)
        notice = UserMessage.objects.select_related("message").get(
            user_profile=user, message_id=events[1]["event"]["message"]
        )
        with override_language("fr"):
            old_role = gettext("Organization administrator")
            new_role = gettext("Organization owner")
        with override_language("es"):
            introduction = gettext("The following changes have been made to your account.")
            changes = gettext(
                "\n- **Old {field_name}:** {old_value}\n- **New {field_name}:** {new_value}\n"
            ).format(field_name="role", old_value=old_role, new_value=new_role)
        self.assertEqual(notice.message.content, (introduction + changes).strip())

    def test_patch_active_guest_role_change_sends_notice_before_channel_loss(self) -> None:
        user = do_create_user(
            "active-scim-moderator@example.org",
            None,
            self.realm,
            "Active SCIM Moderator",
            role=UserProfile.ROLE_MODERATOR,
            acting_user=None,
        )
        Stream.objects.filter(realm=self.realm).update(deactivated=True)
        channel = self.make_stream("public-scim-channel")

        with self.capture_send_event_calls(expected_num_events=5) as events:
            response = self.json_patch(
                f"/scim/v2/Users/{user.id}",
                {
                    "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
                    "Operations": [{"op": "replace", "path": "role", "value": "guest"}],
                },
                **self.scim_headers(),
            )
        self.assertEqual(response.status_code, 200)
        self.assertEqual(
            [notice["event"]["type"] for notice in events],
            ["realm_user", "message", "user_group", "user_group", "stream"],
        )
        notice = UserMessage.objects.select_related("message").get(
            user_profile=user, message_id=events[1]["event"]["message"]
        )
        self.assertIn("**New role:** Guest", notice.message.content)
        self.assertEqual(events[4]["users"], [user.id])
        self.assertEqual(events[4]["event"]["op"], "delete")
        self.assertEqual(events[4]["event"]["stream_ids"], [channel.id])
        user.refresh_from_db()
        self.assertEqual(user.role, UserProfile.ROLE_GUEST)
        self.assertTrue(user.is_active)

    def test_active_name_and_role_notices_follow_update_order(self) -> None:
        new_name = "Updated SCIM Administrator"
        for method in ("PUT", "PATCH"):
            with self.subTest(method=method):
                user = do_create_user(
                    f"active-scim-{method.lower()}@example.org",
                    None,
                    self.realm,
                    "SCIM Administrator",
                    role=UserProfile.ROLE_REALM_ADMINISTRATOR,
                    acting_user=None,
                )
                path = f"/scim/v2/Users/{user.id}"
                with self.capture_send_event_calls(expected_num_events=6) as events:
                    if method == "PUT":
                        response = self.json_put(
                            path,
                            {
                                "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
                                "userName": user.delivery_email,
                                "name": {"formatted": new_name},
                                "role": "owner",
                            },
                            **self.scim_headers(),
                        )
                        expected_person = {"user_id": user.id, "full_name": new_name}
                        expected_order = ["full name", "role"]
                    else:
                        response = self.json_patch(
                            path,
                            {
                                "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
                                "Operations": [
                                    {
                                        "op": "replace",
                                        "value": {"role": "owner", "name.formatted": new_name},
                                    },
                                ],
                            },
                            **self.scim_headers(),
                        )
                        expected_person = {"user_id": user.id, "role": UserProfile.ROLE_REALM_OWNER}
                        expected_order = ["role", "full name"]
                self.assertEqual(response.status_code, 200)
                self.assertEqual(events[0]["event"]["person"], expected_person)
                notices = [
                    UserMessage.objects.select_related("message").get(
                        user_profile=user, message_id=event["event"]["message"]
                    )
                    for event in events
                    if event["event"]["type"] == "message"
                ]
                for notice, field_name in zip(notices, expected_order, strict=True):
                    self.assertIn(f"**Old {field_name}:**", notice.message.content)
                user.refresh_from_db()
                self.assertEqual(user.full_name, new_name)
                self.assertEqual(user.role, UserProfile.ROLE_REALM_OWNER)
                self.assertTrue(user.is_active)

    def test_role_notice_uses_account_status_at_each_patch_operation(self) -> None:
        Stream.objects.filter(realm=self.realm, invite_only=True).update(deactivated=True)
        role = {"op": "replace", "path": "role", "value": "moderator"}
        deactivate = {"op": "replace", "path": "active", "value": False}
        for deactivate_first in (True, False):
            with self.subTest(deactivate_first=deactivate_first):
                user = do_create_user(
                    f"scim-status-{deactivate_first}@example.org",
                    None,
                    self.realm,
                    "SCIM Administrator",
                    role=UserProfile.ROLE_REALM_ADMINISTRATOR,
                    add_initial_stream_subscriptions=False,
                    acting_user=None,
                )
                with self.capture_send_event_calls(
                    expected_num_events=4 if deactivate_first else 5
                ) as events:
                    response = self.json_patch(
                        f"/scim/v2/Users/{user.id}",
                        {
                            "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
                            "Operations": [deactivate, role]
                            if deactivate_first
                            else [role, deactivate],
                        },
                        **self.scim_headers(),
                    )
                self.assertEqual(response.status_code, 200)
                event_types = [notice["event"]["type"] for notice in events]
                if deactivate_first:
                    self.assertEqual(
                        event_types, ["realm_user", "realm_user", "user_group", "user_group"]
                    )
                else:
                    self.assertEqual(
                        event_types,
                        ["realm_user", "message", "user_group", "user_group", "realm_user"],
                    )
                user.refresh_from_db()
                self.assertEqual(user.role, UserProfile.ROLE_MODERATOR)
                self.assertFalse(user.is_active)

    def test_patch_changes_inactive_moderator_role_and_audits_group_swap(self) -> None:
        user = do_create_user(
            "inactive-scim-moderator@example.org",
            None,
            self.realm,
            "Inactive SCIM Moderator",
            role=UserProfile.ROLE_MODERATOR,
            acting_user=None,
        )
        do_deactivate_user(user, acting_user=None)
        Stream.objects.filter(realm=self.realm, invite_only=True).update(deactivated=True)
        last_audit = RealmAuditLog.objects.latest("id").id
        messages_before = UserMessage.objects.filter(user_profile=user).count()
        with self.capture_send_event_calls(expected_num_events=3) as events:
            result = self.json_patch(
                f"/scim/v2/Users/{user.id}",
                {
                    "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
                    "Operations": [{"op": "replace", "path": "role", "value": "administrator"}],
                },
                **self.scim_headers(),
            )
        self.assertEqual(result.status_code, 200)
        user.refresh_from_db()
        self.assertFalse(user.is_active)
        self.assertEqual(user.role, UserProfile.ROLE_REALM_ADMINISTRATOR)
        self.assertEqual(UserMessage.objects.filter(user_profile=user).count(), messages_before)
        self.assertEqual(
            [notice["event"]["op"] for notice in events],
            ["update", "remove_members", "add_members"],
        )
        audits = list(
            RealmAuditLog.objects.filter(id__gt=last_audit, modified_user=user).order_by("id")
        )
        self.assertEqual(
            [audit.event_type for audit in audits],
            [
                AuditLogEventType.USER_ROLE_CHANGED,
                AuditLogEventType.USER_GROUP_DIRECT_USER_MEMBERSHIP_REMOVED,
                AuditLogEventType.USER_GROUP_DIRECT_USER_MEMBERSHIP_ADDED,
            ],
        )
        self.assertIn(RealmAuditLog.ROLE_COUNT, audits[0].extra_data)
        role_groups = UserGroupMembership.objects.filter(user_profile=user).values_list(
            "user_group__named_user_group__name", flat=True
        )
        self.assertIn(SystemGroups.ADMINISTRATORS, role_groups)
        self.assertNotIn(SystemGroups.MODERATORS, role_groups)

    def test_patch_inactive_role_events_respect_restricted_profile_access(self) -> None:
        user = do_create_user(
            "scim-moderator@example.org",
            None,
            self.realm,
            "SCIM Moderator",
            role=UserProfile.ROLE_MODERATOR,
            acting_user=None,
        )
        sharing_guest = self.example_user("cordelia")
        dm_guest = self.example_user("desdemona")
        other_guest = self.example_user("othello")
        guests = [sharing_guest, dm_guest, other_guest]
        UserProfile.objects.filter(id__in=[guest.id for guest in guests]).update(
            role=UserProfile.ROLE_GUEST
        )
        Subscription.objects.filter(user_profile__in=[user, *guests]).update(active=False)
        channel = self.make_stream("scim-role-viewers")
        self.subscribe(user, channel.name)
        self.subscribe(sharing_guest, channel.name)
        get_or_create_direct_message_group([user.id, dm_guest.id, self.example_user("hamlet").id])
        members = NamedUserGroup.objects.get(name=SystemGroups.MEMBERS, realm=self.realm)
        do_change_realm_permission_group_setting(
            self.realm, "can_access_all_users_group", members, acting_user=None
        )
        do_deactivate_user(user, acting_user=None)
        Stream.objects.filter(realm=self.realm, invite_only=True).update(deactivated=True)

        with self.capture_send_event_calls(expected_num_events=3) as events:
            response = self.json_patch(
                f"/scim/v2/Users/{user.id}",
                {
                    "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
                    "Operations": [{"op": "replace", "path": "role", "value": "administrator"}],
                },
                **self.scim_headers(),
            )
        self.assertEqual(response.status_code, 200)
        self.assertEqual(
            [notice["event"]["op"] for notice in events],
            ["update", "remove_members", "add_members"],
        )
        active_users = list(self.realm.get_active_users().values_list("id", flat=True))
        active_non_guests = self.realm.get_active_users().exclude(role=UserProfile.ROLE_GUEST)
        self.assertNotIn(user.id, active_users)
        self.assertIn(other_guest.id, active_users)
        self.assertCountEqual(
            events[0]["users"],
            [
                user.id,
                sharing_guest.id,
                dm_guest.id,
                *active_non_guests.values_list("id", flat=True),
            ],
        )
        for event in events[1:]:
            self.assertCountEqual(event["users"], active_users)

    def test_patch_inactive_member_role_updates_full_membership(self) -> None:
        user = do_create_user(
            "scim-member-role@example.org",
            None,
            self.realm,
            "SCIM Member Role",
            role=UserProfile.ROLE_MODERATOR,
            acting_user=None,
        )
        do_deactivate_user(user, acting_user=None)
        self.realm.waiting_period_threshold = 7
        self.realm.save(update_fields=["waiting_period_threshold"])
        full_members = NamedUserGroup.objects.get(realm=self.realm, name=SystemGroups.FULL_MEMBERS)
        nobody = NamedUserGroup.objects.get(realm=self.realm, name=SystemGroups.NOBODY)
        Stream.objects.filter(realm=self.realm).update(
            can_add_subscribers_group=nobody,
            can_administer_channel_group=nobody,
            can_subscribe_group=nobody,
        )
        original_join_date = user.date_joined
        for full in (True, False):
            user.date_joined = original_join_date - timedelta(days=14 if full else 0)
            user.save(update_fields=["date_joined"])
            for role in ("member", "moderator"):
                with self.subTest(full=full, role=role):
                    last_audit = RealmAuditLog.objects.latest("id").id
                    with self.capture_send_event_calls(
                        expected_num_events=4 if full else 3
                    ) as events:
                        response = self.json_patch(
                            f"/scim/v2/Users/{user.id}",
                            {
                                "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
                                "Operations": [{"op": "replace", "path": "role", "value": role}],
                            },
                            **self.scim_headers(),
                        )
                    self.assertEqual(response.status_code, 200)
                    becoming_member = role == "member"
                    self.assertEqual(
                        full_members.direct_members.filter(id=user.id).exists(),
                        full and becoming_member,
                    )
                    self.assertEqual(
                        [notice["event"]["op"] for notice in events[:3]],
                        ["update", "remove_members", "add_members"],
                    )
                    auditable_changes = RealmAuditLog.objects.filter(
                        id__gt=last_audit, modified_user=user
                    ).order_by("id")
                    expected_types = [
                        AuditLogEventType.USER_ROLE_CHANGED,
                        AuditLogEventType.USER_GROUP_DIRECT_USER_MEMBERSHIP_REMOVED,
                        AuditLogEventType.USER_GROUP_DIRECT_USER_MEMBERSHIP_ADDED,
                    ]
                    if full:
                        self.assertEqual(events[3]["event"]["group_id"], full_members.id)
                        self.assertEqual(
                            events[3]["event"]["op"],
                            "add_members" if becoming_member else "remove_members",
                        )
                        expected_types.append(
                            AuditLogEventType.USER_GROUP_DIRECT_USER_MEMBERSHIP_ADDED
                            if becoming_member
                            else AuditLogEventType.USER_GROUP_DIRECT_USER_MEMBERSHIP_REMOVED
                        )
                    self.assertEqual(
                        list(auditable_changes.values_list("event_type", flat=True)),
                        expected_types,
                    )

    def test_patch_inactive_guest_role_channel_events(self) -> None:
        user = do_create_user(
            "inactive-scim-guest@example.org",
            None,
            self.realm,
            "Inactive SCIM Guest",
            role=UserProfile.ROLE_GUEST,
            acting_user=None,
        )
        Stream.objects.filter(realm=self.realm).update(deactivated=True)
        shared = self.make_stream("scim-guest-shared")
        self.subscribe(user, shared.name)
        self.make_stream("scim-guest-web-public", is_web_public=True)
        do_deactivate_user(user, acting_user=None)

        groups = NamedUserGroup.objects.filter(realm=self.realm)
        everyone = groups.get(name=SystemGroups.EVERYONE)
        members = groups.get(name=SystemGroups.MEMBERS)
        full_members = groups.get(name=SystemGroups.FULL_MEMBERS)
        nobody = groups.get(name=SystemGroups.NOBODY)
        self.realm.waiting_period_threshold = 0
        self.realm.save(update_fields=["waiting_period_threshold"])
        unsubscribed = self.make_stream("scim-guest-unsubscribed")
        subscriber = self.example_user("hamlet")
        self.subscribe(subscriber, unsubscribed.name)
        inactive_subscriber = self.example_user("othello")
        self.subscribe(inactive_subscriber, unsubscribed.name)
        do_deactivate_user(inactive_subscriber, acting_user=None)
        Stream.objects.filter(realm=self.realm).update(
            can_add_subscribers_group=nobody,
            can_administer_channel_group=nobody,
            can_subscribe_group=nobody,
        )

        for role, old_group, new_group in (
            ("member", everyone, members),
            ("guest", members, everyone),
        ):
            with self.subTest(role=role):
                with self.capture_send_event_calls(
                    expected_num_events=5 if role == "guest" else 6
                ) as events:
                    response = self.json_patch(
                        f"/scim/v2/Users/{user.id}",
                        {
                            "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
                            "Operations": [{"op": "replace", "path": "role", "value": role}],
                        },
                        **self.scim_headers(),
                    )
                self.assertEqual(response.status_code, 200)
                self.assertEqual(
                    [notice["event"]["op"] for notice in events[:3]],
                    ["update", "remove_members", "add_members"],
                )
                self.assertEqual(events[1]["event"]["group_id"], old_group.id)
                self.assertEqual(events[2]["event"]["group_id"], new_group.id)
                self.assertEqual(events[3]["event"]["group_id"], full_members.id)
                self.assertEqual(
                    events[3]["event"]["op"], "remove_members" if role == "guest" else "add_members"
                )
                self.assertEqual(events[4]["users"], [user.id])
                if role == "guest":
                    self.assertEqual(
                        events[4]["event"],
                        {
                            "type": "stream",
                            "op": "delete",
                            "streams": [{"stream_id": unsubscribed.id}],
                            "stream_ids": [unsubscribed.id],
                            "for_archiving": False,
                        },
                    )
                else:
                    self.assertEqual(events[4]["event"]["op"], "create")
                    self.assertFalse(events[4]["event"]["for_unarchiving"])
                    self.assertEqual(
                        [stream["stream_id"] for stream in events[4]["event"]["streams"]],
                        [unsubscribed.id],
                    )
                    self.assertEqual(events[5]["users"], [user.id])
                    self.assertEqual(
                        events[5]["event"],
                        {
                            "type": "subscription",
                            "op": "peer_add",
                            "stream_ids": [unsubscribed.id],
                            "user_ids": [subscriber.id],
                        },
                    )
        user.refresh_from_db()
        self.assertEqual(user.role, UserProfile.ROLE_GUEST)
        self.assertFalse(user.is_active)
        self.assertTrue(
            Subscription.objects.filter(
                user_profile=user, recipient=shared.recipient, active=True
            ).exists()
        )

    def test_patch_deactivate_reactivate_user(self) -> None:
        hamlet = self.example_user("hamlet")
        # Payload for a PATCH request to deactivate the user.
        payload = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            "Operations": [{"op": "replace", "path": "active", "value": False}],
        }

        result = self.json_patch(f"/scim/v2/Users/{hamlet.id}", payload, **self.scim_headers())
        self.assertEqual(result.status_code, 200)

        hamlet.refresh_from_db()
        self.assertEqual(hamlet.is_active, False)

        # Payload for a PATCH request to reactivate the user.
        payload = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            "Operations": [{"op": "replace", "path": "active", "value": True}],
        }
        result = self.json_patch(f"/scim/v2/Users/{hamlet.id}", payload, **self.scim_headers())
        self.assertEqual(result.status_code, 200)
        hamlet.refresh_from_db()
        self.assertEqual(hamlet.is_active, True)

    def test_patch_unsupported_attribute(self) -> None:
        hamlet = self.example_user("hamlet")
        # Payload for a PATCH request to change the middle name of the user - which is not supported.
        payload = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            "Operations": [{"op": "replace", "path": "name.middleName", "value": "John"}],
        }

        with self.assertLogs("django.request", "ERROR") as m:
            result = self.json_patch(f"/scim/v2/Users/{hamlet.id}", payload, **self.scim_headers())
            self.assertEqual(
                orjson.loads(result.content),
                {
                    "schemas": ["urn:ietf:params:scim:api:messages:2.0:Error"],
                    "detail": "Not Implemented",
                    "status": 501,
                },
            )
            self.assertEqual(
                m.output, [f"ERROR:django.request:Not Implemented: /scim/v2/Users/{hamlet.id}"]
            )

    def test_scim_client_requester_for_logs(self) -> None:
        hamlet = self.example_user("hamlet")
        with self.assertLogs("zulip.requests", level="INFO") as m:
            result = self.client_get(f"/scim/v2/Users/{hamlet.id}", {}, **self.scim_headers())
        self.assertIn(
            f"scim-client:{settings.SCIM_CONFIG['zulip']['scim_client_name']}:realm:{hamlet.realm.id}",
            m.output[0],
        )
        self.assertEqual(result.status_code, 200)

    def test_post_with_custom_profile_fields(self) -> None:
        field_map = {"phone_number": "phoneNumber", "birthday": "birthday"}
        payload = {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
            "userName": "newuser@zulip.com",
            "name": {"formatted": "New User"},
            "active": True,
            "phoneNumber": "123456789",
            "birthday": "2000-01-01",
        }

        with self.mock_custom_profile_field_map(field_map):
            result = self.client_post(
                "/scim/v2/Users", payload, content_type="application/json", **self.scim_headers()
            )
        self.assertEqual(result.status_code, 201)
        output_data = orjson.loads(result.content)

        new_user = UserProfile.objects.get(delivery_email="newuser@zulip.com")

        phone_field = CustomProfileField.objects.get(realm=new_user.realm, name="Phone number")
        phone_value = CustomProfileFieldValue.objects.get(user_profile=new_user, field=phone_field)
        self.assertEqual(phone_value.value, "123456789")

        birthday_field = CustomProfileField.objects.get(realm=new_user.realm, name="Birthday")
        birthday_value = CustomProfileFieldValue.objects.get(
            user_profile=new_user, field=birthday_field
        )
        self.assertEqual(birthday_value.value, "2000-01-01")

        expected_response_schema = self.generate_user_schema(
            new_user,
            expected_custom_profile_fields={"phoneNumber": "123456789", "birthday": "2000-01-01"},
        )
        self.assertEqual(output_data, expected_response_schema)

    def test_put_with_custom_profile_fields(self) -> None:
        hamlet = self.example_user("hamlet")
        field_map = {"phone_number": "phoneNumber"}
        payload = {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
            "id": hamlet.id,
            "userName": hamlet.delivery_email,
            "name": {"formatted": hamlet.full_name},
            "active": True,
            "phoneNumber": "987654321",
        }

        with self.mock_custom_profile_field_map(field_map):
            result = self.json_put(f"/scim/v2/Users/{hamlet.id}", payload, **self.scim_headers())
            self.assertEqual(result.status_code, 200)

            output_data = orjson.loads(result.content)
            expected_response_schema = self.generate_user_schema(
                hamlet, expected_custom_profile_fields={"phoneNumber": "987654321"}
            )
            self.assertEqual(output_data, expected_response_schema)

        phone_field = CustomProfileField.objects.get(realm=hamlet.realm, name="Phone number")
        phone_value = CustomProfileFieldValue.objects.get(user_profile=hamlet, field=phone_field)
        self.assertEqual(phone_value.value, "987654321")

    def test_patch_custom_profile_fields(self) -> None:
        hamlet = self.example_user("hamlet")
        field_map = {"phone_number": "phoneNumber"}

        # First, test PATCH with a path specified.
        payload = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            "Operations": [
                {"op": "replace", "path": "phoneNumber", "value": "111222333"},
            ],
        }

        with self.mock_custom_profile_field_map(field_map):
            result = self.json_patch(f"/scim/v2/Users/{hamlet.id}", payload, **self.scim_headers())
            self.assertEqual(result.status_code, 200)

            output_data = orjson.loads(result.content)
            expected_response_schema = self.generate_user_schema(
                hamlet, expected_custom_profile_fields={"phoneNumber": "111222333"}
            )
            self.assertEqual(output_data, expected_response_schema)

        phone_field = CustomProfileField.objects.get(realm=hamlet.realm, name="Phone number")
        phone_value = CustomProfileFieldValue.objects.get(user_profile=hamlet, field=phone_field)
        self.assertEqual(phone_value.value, "111222333")

        # Now test the other PATCH form, without path, specifying
        # the attribute to modify in the value dict.
        payload = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            "Operations": [
                {"op": "replace", "value": {"phoneNumber": "444555666"}},
            ],
        }

        with self.mock_custom_profile_field_map(field_map):
            result = self.json_patch(f"/scim/v2/Users/{hamlet.id}", payload, **self.scim_headers())
            self.assertEqual(result.status_code, 200)

            output_data = orjson.loads(result.content)
            expected_response_schema = self.generate_user_schema(
                hamlet, expected_custom_profile_fields={"phoneNumber": "444555666"}
            )
            self.assertEqual(output_data, expected_response_schema)

        phone_value.refresh_from_db()
        self.assertEqual(phone_value.value, "444555666")

    def test_get_with_custom_profile_fields(self) -> None:
        hamlet = self.example_user("hamlet")
        field_map = {"phone_number": "phoneNumber"}

        phone_field = CustomProfileField.objects.get(realm=hamlet.realm, name="Phone number")
        CustomProfileFieldValue.objects.update_or_create(
            user_profile=hamlet,
            field=phone_field,
            defaults={"value": "gettest123"},
        )

        with self.mock_custom_profile_field_map(field_map):
            result = self.client_get(f"/scim/v2/Users/{hamlet.id}", {}, **self.scim_headers())
        self.assertEqual(result.status_code, 200)
        output_data = orjson.loads(result.content)

        # The response should include the standard schema plus the custom field.
        expected_response_schema = self.generate_user_schema(
            hamlet, expected_custom_profile_fields={"phoneNumber": "gettest123"}
        )
        self.assertEqual(output_data, expected_response_schema)

    def test_custom_profile_field_invalid_data(self) -> None:
        field_map = {"birthday": "birthday"}

        # Test with an existing user (PUT): an invalid date string for a date field.
        hamlet = self.example_user("hamlet")
        payload = {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
            "id": hamlet.id,
            "userName": hamlet.delivery_email,
            "name": {"formatted": hamlet.full_name},
            "active": True,
            "birthday": "not-a-date",
        }

        with self.mock_custom_profile_field_map(field_map):
            result = self.json_put(f"/scim/v2/Users/{hamlet.id}", payload, **self.scim_headers())
        self.assertEqual(
            orjson.loads(result.content),
            {
                "schemas": ["urn:ietf:params:scim:api:messages:2.0:Error"],
                "detail": "Invalid data for birthday field: Birthday is not a date",
                "status": 400,
            },
        )

        # Test the new user creation codepath (POST) with same invalid data.
        # The request should fail validation and thus no user will be created.
        original_user_count = UserProfile.objects.count()
        payload = {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
            "userName": "newuser@zulip.com",
            "name": {"formatted": "New User"},
            "active": True,
            "birthday": "not-a-date",
        }

        with self.mock_custom_profile_field_map(field_map):
            result = self.client_post(
                "/scim/v2/Users", payload, content_type="application/json", **self.scim_headers()
            )
        self.assertEqual(
            orjson.loads(result.content),
            {
                "schemas": ["urn:ietf:params:scim:api:messages:2.0:Error"],
                "detail": "Invalid data for birthday field: Birthday is not a date",
                "status": 400,
            },
        )
        self.assertEqual(UserProfile.objects.count(), original_user_count)

    def test_custom_profile_field_value_truncation(self) -> None:
        hamlet = self.example_user("hamlet")
        field_map = {"phone_number": "phoneNumber", "biography": "biography"}
        long_short_value = "x" * 60
        expected_short_value = "x" * 49 + "…"
        long_long_value = "y" * 510
        expected_long_value = "y" * 499 + "…"
        payload = {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
            "id": hamlet.id,
            "userName": hamlet.delivery_email,
            "name": {"formatted": hamlet.full_name},
            "active": True,
            "phoneNumber": long_short_value,
            "biography": long_long_value,
        }

        with (
            self.mock_custom_profile_field_map(field_map),
            self.assertLogs("zerver.lib.scim", level="WARNING") as log_output,
        ):
            result = self.json_put(f"/scim/v2/Users/{hamlet.id}", payload, **self.scim_headers())
        self.assertEqual(result.status_code, 200)
        self.assertEqual(
            log_output.output,
            [
                f"WARNING:zerver.lib.scim:Truncated value for custom profile field phone_number of user {hamlet.id} to 50 characters.",
                f"WARNING:zerver.lib.scim:Truncated value for custom profile field biography of user {hamlet.id} to 500 characters.",
            ],
        )

        phone_field = CustomProfileField.objects.get(realm=hamlet.realm, name="Phone number")
        phone_value = CustomProfileFieldValue.objects.get(user_profile=hamlet, field=phone_field)
        self.assertEqual(phone_value.value, expected_short_value)

        biography_field = CustomProfileField.objects.get(realm=hamlet.realm, name="Biography")
        biography_value = CustomProfileFieldValue.objects.get(
            user_profile=hamlet, field=biography_field
        )
        self.assertEqual(biography_value.value, expected_long_value)

    def test_custom_profile_field_nonexistent_field(self) -> None:
        # Map a SCIM attribute to a var_name that doesn't match any custom profile field.
        field_map = {"nonexistent_field": "someAttr"}

        hamlet = self.example_user("hamlet")
        payload = {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
            "id": hamlet.id,
            "userName": hamlet.delivery_email,
            "name": {"formatted": hamlet.full_name},
            "active": True,
            "someAttr": "somevalue",
        }

        with self.mock_custom_profile_field_map(field_map):
            result = self.json_put(f"/scim/v2/Users/{hamlet.id}", payload, **self.scim_headers())
        self.assertEqual(
            orjson.loads(result.content),
            {
                "schemas": ["urn:ietf:params:scim:api:messages:2.0:Error"],
                "detail": "Custom profile field with name nonexistent_field not found.",
                "status": 400,
            },
        )

        # Test with a new user (POST). Early validation should reject
        # the request before creating the user.
        original_user_count = UserProfile.objects.count()
        payload = {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
            "userName": "newuser@zulip.com",
            "name": {"formatted": "New User"},
            "active": True,
            "someAttr": "somevalue",
        }

        with self.mock_custom_profile_field_map(field_map):
            result = self.client_post(
                "/scim/v2/Users", payload, content_type="application/json", **self.scim_headers()
            )
        self.assertEqual(
            orjson.loads(result.content),
            {
                "schemas": ["urn:ietf:params:scim:api:messages:2.0:Error"],
                "detail": "Custom profile field with name nonexistent_field not found.",
                "status": 400,
            },
        )
        self.assertEqual(UserProfile.objects.count(), original_user_count)

    def test_no_custom_profile_field_map_ignores_extra_attrs(self) -> None:
        """
        When custom_profile_field_map is not configured, extra attributes
        in the SCIM payload are silently ignored.
        """
        payload = {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
            "userName": "newuser@zulip.com",
            "name": {"formatted": "New User"},
            "active": True,
            "phoneNumber": "123456789",
        }

        result = self.client_post(
            "/scim/v2/Users", payload, content_type="application/json", **self.scim_headers()
        )
        self.assertEqual(result.status_code, 201)
        output_data = orjson.loads(result.content)

        new_user = UserProfile.objects.get(delivery_email="newuser@zulip.com")
        phone_field = CustomProfileField.objects.get(realm=new_user.realm, name="Phone number")
        self.assertFalse(
            CustomProfileFieldValue.objects.filter(
                user_profile=new_user, field=phone_field
            ).exists()
        )

        expected_response_schema = self.generate_user_schema(new_user)
        self.assertEqual(output_data, expected_response_schema)


class TestSCIMGroup(SCIMTestCase):
    """
    SCIM groups aren't implemented yet. An implementation will modify this class
    to actually test desired behavior.
    """

    def generate_group_schema(self, user_group: NamedUserGroup) -> dict[str, Any]:
        return {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:Group"],
            "id": str(user_group.id),
            "displayName": user_group.name,
            "members": [
                {
                    "value": str(user_profile.id),
                    "$ref": f"http://zulip.testserver/scim/v2/Users/{user_profile.id}",
                    "display": user_profile.full_name,
                    "type": "User",
                }
                for user_profile in UserProfile.objects.filter(
                    id__in=get_user_group_direct_member_ids(user_group), is_bot=False
                ).order_by("id")
            ],
            "meta": {
                "resourceType": "Group",
                "location": f"http://zulip.testserver/scim/v2/Groups/{user_group.id}",
            },
        }

    def test_get_by_id(self) -> None:
        realm = get_realm("zulip")
        desdemona = self.example_user("desdemona")
        hamlet = self.example_user("hamlet")
        bot = self.create_test_bot("whatever", hamlet)

        # We include a bot in the group memberships to verify that bots are ignored.
        test_group = check_add_user_group(realm, "Test group", [hamlet, bot], acting_user=desdemona)

        expected_data = self.generate_group_schema(test_group)
        result = self.client_get(f"/scim/v2/Groups/{test_group.id}", {}, **self.scim_headers())

        self.assertEqual(result.status_code, 200)

        output_data = orjson.loads(result.content)
        self.assertEqual(output_data, expected_data)

        member_ids = [int(user_dict["value"]) for user_dict in output_data["members"]]
        self.assertIn(hamlet.id, member_ids)
        self.assertNotIn(bot.id, member_ids)

    def test_get_basic_filter_by_display_name(self) -> None:
        realm = get_realm("zulip")
        hamlet = self.example_user("hamlet")
        desdemona = self.example_user("desdemona")
        test_group = check_add_user_group(realm, "Test group", [hamlet], acting_user=desdemona)

        expected_response_schema = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:ListResponse"],
            "totalResults": 1,
            "itemsPerPage": 1,
            "startIndex": 1,
            "Resources": [self.generate_group_schema(test_group)],
        }

        result = self.client_get(
            f'/scim/v2/Groups?filter=displayName eq "{test_group.name}"',
            {},
            **self.scim_headers(),
        )
        self.assertEqual(result.status_code, 200)

        output_data = orjson.loads(result.content)
        self.assertEqual(output_data, expected_response_schema)

        # Deactivated groups are invisible to SCIM.
        do_deactivate_user_group(test_group, acting_user=None)

        expected_response_schema = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:ListResponse"],
            "totalResults": 0,
            "itemsPerPage": 0,
            "startIndex": 1,
            "Resources": [],
        }
        result = self.client_get(
            f'/scim/v2/Groups?filter=displayName eq "{test_group.name}"',
            {},
            **self.scim_headers(),
        )
        self.assertEqual(result.status_code, 200)

        output_data = orjson.loads(result.content)
        self.assertEqual(output_data, expected_response_schema)

    def test_get_all_with_pagination(self) -> None:
        realm = get_realm("zulip")

        result_all = self.client_get("/scim/v2/Groups", {}, **self.scim_headers())
        self.assertEqual(result_all.status_code, 200)
        output_data_all = orjson.loads(result_all.content)

        count = NamedUserGroup.objects.filter(realm_for_sharding=realm).count()
        expected_response_schema = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:ListResponse"],
            "totalResults": count,
            "itemsPerPage": count,
            "startIndex": 1,
            "Resources": [
                self.generate_group_schema(group)
                for group in NamedUserGroup.objects.filter(realm_for_sharding=realm).order_by("id")
            ],
        }

        self.assertEqual(output_data_all, expected_response_schema)

        # Next we test pagination, just like in TestSCIMUser.test_get_all_with_pagination.
        result_offset_limited = self.client_get(
            "/scim/v2/Groups?startIndex=4&count=3", {}, **self.scim_headers()
        )
        self.assertEqual(result_offset_limited.status_code, 200)
        output_data_offset_limited = orjson.loads(result_offset_limited.content)
        self.assertEqual(output_data_offset_limited["itemsPerPage"], 3)
        self.assertEqual(output_data_offset_limited["startIndex"], 4)
        self.assertEqual(
            output_data_offset_limited["totalResults"], output_data_all["totalResults"]
        )
        self.assert_length(output_data_offset_limited["Resources"], 3)

        self.assertEqual(output_data_offset_limited["Resources"], output_data_all["Resources"][3:6])

    def test_post(self) -> None:
        payload: dict[str, Any] = {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:Group"],
            "displayName": "New group without members",
            "members": [],
        }
        original_group_count = NamedUserGroup.objects.count()
        result = self.client_post(
            "/scim/v2/Groups", payload, content_type="application/json", **self.scim_headers()
        )
        self.assertEqual(result.status_code, 201)
        output_data = orjson.loads(result.content)

        self.assertEqual(NamedUserGroup.objects.count(), original_group_count + 1)

        new_group = NamedUserGroup.objects.latest("id")
        self.assertEqual(new_group.name, "New group without members")
        self.assertEqual(set(get_user_group_direct_member_ids(new_group)), set())

        expected_response_schema = self.generate_group_schema(new_group)
        self.assertEqual(expected_response_schema, output_data)

        hamlet = self.example_user("hamlet")
        payload = {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:Group"],
            "displayName": "New group with members",
            "members": [{"value": str(hamlet.id)}],
        }
        result = self.client_post(
            "/scim/v2/Groups", payload, content_type="application/json", **self.scim_headers()
        )
        self.assertEqual(result.status_code, 201)
        output_data = orjson.loads(result.content)

        self.assertEqual(NamedUserGroup.objects.count(), original_group_count + 2)

        new_group = NamedUserGroup.objects.latest("id")
        self.assertEqual(new_group.name, "New group with members")
        self.assertEqual(set(get_user_group_direct_member_ids(new_group)), {hamlet.id})

        expected_response_schema = self.generate_group_schema(new_group)
        self.assertEqual(expected_response_schema, output_data)

        # Can't create a group with a name that already matches another group.
        last_audit_id = RealmAuditLog.objects.latest("id").id
        payload = {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:Group"],
            "displayName": new_group.name,
            "members": [{"value": str(self.lear_user("king").id)}],
        }
        result = self.client_post(
            "/scim/v2/Groups", payload, content_type="application/json", **self.scim_headers()
        )
        self.assertEqual(result.status_code, 409)
        self.assertEqual(
            orjson.loads(result.content),
            {
                "schemas": ["urn:ietf:params:scim:api:messages:2.0:Error"],
                "detail": f"Group name already in use: {new_group.name}",
                "status": 409,
                "scimType": "uniqueness",
            },
        )
        self.assertEqual(NamedUserGroup.objects.count(), original_group_count + 2)
        self.assertFalse(RealmAuditLog.objects.filter(id__gt=last_audit_id).exists())

    def test_patch_group_name_conflict_rolls_back_earlier_steps(self) -> None:
        user = self.example_user("hamlet")
        member = self.example_user("othello")
        group = check_add_user_group(self.realm, "Original group", [user], acting_user=user)
        conflict = check_add_user_group(self.realm, "Taken group", [], acting_user=user)
        last_audit_id = RealmAuditLog.objects.latest("id").id
        payload = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            "Operations": [
                {"op": "add", "path": "members", "value": [{"value": str(member.id)}]},
                {"op": "replace", "path": "displayName", "value": "Temporary group"},
                {"op": "replace", "path": "displayName", "value": conflict.name},
            ],
        }
        response = self.json_patch(f"/scim/v2/Groups/{group.id}", payload, **self.scim_headers())
        self.assertEqual(response.status_code, 409)
        self.assertEqual(
            orjson.loads(response.content),
            {
                "schemas": ["urn:ietf:params:scim:api:messages:2.0:Error"],
                "detail": f"Group name already in use: {conflict.name}",
                "status": 409,
                "scimType": "uniqueness",
            },
        )
        group.refresh_from_db()
        self.assertEqual(group.name, "Original group")
        self.assertCountEqual(get_user_group_direct_member_ids(group), [user.id])
        self.assertFalse(RealmAuditLog.objects.filter(id__gt=last_audit_id).exists())

    def test_put_change_name_and_members(self) -> None:
        realm = get_realm("zulip")
        hamlet = self.example_user("hamlet")
        desdemona = self.example_user("desdemona")
        othello = self.example_user("othello")

        test_group = check_add_user_group(
            realm, "Test group", [hamlet, desdemona], acting_user=desdemona
        )

        # PUT replaces all specified attributes of the group. Thus,
        # this payload will replace both the name and set of members of
        # the group.
        payload = {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:Group"],
            "id": test_group.id,
            "displayName": "New test group name",
            "members": [{"value": str(hamlet.id)}, {"value": str(othello.id)}],
        }
        result = self.json_put(f"/scim/v2/Groups/{test_group.id}", payload, **self.scim_headers())
        self.assertEqual(result.status_code, 200)

        test_group.refresh_from_db()
        self.assertEqual(test_group.name, "New test group name")
        new_member_ids = get_user_group_direct_member_ids(test_group)
        self.assertEqual(set(new_member_ids), {hamlet.id, othello.id})

        output_data = orjson.loads(result.content)
        expected_response_schema = self.generate_group_schema(test_group)
        self.assertEqual(output_data, expected_response_schema)

        conflicting_group = check_add_user_group(
            realm, "Conflicting group", [hamlet, desdemona], acting_user=desdemona
        )
        payload = {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:Group"],
            "id": test_group.id,
            "displayName": conflicting_group.name,
            "members": [{"value": str(hamlet.id)}, {"value": str(othello.id)}],
        }
        result = self.json_put(f"/scim/v2/Groups/{test_group.id}", payload, **self.scim_headers())
        self.assertEqual(
            orjson.loads(result.content),
            {
                "schemas": ["urn:ietf:params:scim:api:messages:2.0:Error"],
                "detail": f"Group name already in use: {conflicting_group.name}",
                "status": 409,
                "scimType": "uniqueness",
            },
        )

        # Deactivated groups are invisible to SCIM.
        do_deactivate_user_group(test_group, acting_user=None)

        payload = {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:Group"],
            "id": test_group.id,
            "displayName": "some new name - but group should not get updated",
            "members": [{"value": str(hamlet.id)}, {"value": str(othello.id)}],
        }
        result = self.json_put(f"/scim/v2/Groups/{test_group.id}", payload, **self.scim_headers())
        self.assertEqual(
            orjson.loads(result.content),
            {
                "schemas": ["urn:ietf:params:scim:api:messages:2.0:Error"],
                "detail": f"Resource {test_group.id} not found",
                "status": 404,
            },
        )
        test_group.refresh_from_db()
        self.assertEqual(test_group.name, "New test group name")

    def test_patch_add_remove_operations(self) -> None:
        realm = get_realm("zulip")
        hamlet = self.example_user("hamlet")
        desdemona = self.example_user("desdemona")
        othello = self.example_user("othello")
        cordelia = self.example_user("cordelia")
        iago = self.example_user("iago")

        test_group = check_add_user_group(
            realm, "Test group", [hamlet, desdemona], acting_user=desdemona
        )

        payload = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            "Operations": [
                {
                    "op": "add",
                    "path": "members",
                    "value": [
                        {"value": str(othello.id)},
                        {"value": str(cordelia.id)},
                        # Include a user who's already in the group in this list, to verify that trying to add
                        # a user who's already in the group is gracefully ignored.
                        {"value": str(desdemona.id)},
                    ],
                }
            ],
        }

        result = self.json_patch(f"/scim/v2/Groups/{test_group.id}", payload, **self.scim_headers())
        self.assertEqual(result.status_code, 200)

        self.assertEqual(
            set(get_user_group_direct_member_ids(test_group)),
            {hamlet.id, desdemona.id, othello.id, cordelia.id},
        )

        output_data = orjson.loads(result.content)
        expected_response_schema = self.generate_group_schema(test_group)
        self.assertEqual(output_data, expected_response_schema)

        payload = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            "Operations": [
                {
                    "op": "remove",
                    "path": "members",
                    # Similarly to the user addition case, here, for user removal,
                    # we include a user who's not in the group. Trying to remove a user
                    # who's not in the group should gracefully be ignored.
                    "value": [
                        {"value": str(othello.id)},
                        {"value": str(cordelia.id)},
                        {"value": str(iago.id)},
                    ],
                }
            ],
        }

        result = self.json_patch(f"/scim/v2/Groups/{test_group.id}", payload, **self.scim_headers())
        self.assertEqual(result.status_code, 200)

        self.assertEqual(
            set(get_user_group_direct_member_ids(test_group)), {hamlet.id, desdemona.id}
        )

        output_data = orjson.loads(result.content)
        expected_response_schema = self.generate_group_schema(test_group)
        self.assertEqual(output_data, expected_response_schema)

        # Now try a sequence of operations and verify the final result
        # is as expected.
        last_audit_id = RealmAuditLog.objects.latest("id").id
        payload = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            "Operations": [
                {
                    "op": "add",
                    "path": "members",
                    "value": [{"value": str(othello.id)}, {"value": str(cordelia.id)}],
                },
                {
                    "op": "remove",
                    "path": "members",
                    "value": [{"value": str(desdemona.id)}, {"value": str(hamlet.id)}],
                },
                {
                    "op": "add",
                    "path": "members",
                    "value": [{"value": str(hamlet.id)}],
                },
            ],
        }

        result = self.json_patch(f"/scim/v2/Groups/{test_group.id}", payload, **self.scim_headers())
        self.assertEqual(result.status_code, 200)

        self.assertEqual(
            set(get_user_group_direct_member_ids(test_group)), {hamlet.id, othello.id, cordelia.id}
        )
        self.assertEqual(
            list(
                RealmAuditLog.objects.filter(modified_user_group=test_group, id__gt=last_audit_id)
                .order_by("id")
                .values_list("event_type", flat=True)
            ),
            [
                AuditLogEventType.USER_GROUP_DIRECT_USER_MEMBERSHIP_ADDED,
                AuditLogEventType.USER_GROUP_DIRECT_USER_MEMBERSHIP_ADDED,
                AuditLogEventType.USER_GROUP_DIRECT_USER_MEMBERSHIP_REMOVED,
                AuditLogEventType.USER_GROUP_DIRECT_USER_MEMBERSHIP_REMOVED,
                AuditLogEventType.USER_GROUP_DIRECT_USER_MEMBERSHIP_ADDED,
            ],
        )

        output_data = orjson.loads(result.content)
        expected_response_schema = self.generate_group_schema(test_group)
        self.assertEqual(output_data, expected_response_schema)

    def test_patch_remove_operation_with_complex_path(self) -> None:
        # We generally don't support PATCH requests with complex paths.
        # but have to make an exception for "remove a user from a group"
        # requests from Okta, which for some reason are sent with
        # complex paths.
        #
        # See ZulipSCIMGroup.handle_remove for details.
        realm = get_realm("zulip")
        hamlet = self.example_user("hamlet")
        desdemona = self.example_user("desdemona")

        test_group = check_add_user_group(
            realm, "Test group", [hamlet, desdemona], acting_user=desdemona
        )
        payload = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            "Operations": [
                {
                    "op": "remove",
                    "path": f'members[value eq "{hamlet.id!s}"]',
                }
            ],
        }

        result = self.json_patch(f"/scim/v2/Groups/{test_group.id}", payload, **self.scim_headers())
        self.assertEqual(result.status_code, 200)

        self.assertEqual(set(get_user_group_direct_member_ids(test_group)), {desdemona.id})

        output_data = orjson.loads(result.content)
        expected_response_schema = self.generate_group_schema(test_group)
        self.assertEqual(output_data, expected_response_schema)

    def test_patch_replace_operation(self) -> None:
        realm = get_realm("zulip")
        hamlet = self.example_user("hamlet")
        desdemona = self.example_user("desdemona")
        othello = self.example_user("othello")

        test_group = check_add_user_group(
            realm, "Test group", [hamlet, desdemona], acting_user=desdemona
        )

        payload = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            "Operations": [
                {"op": "replace", "path": "displayName", "value": "New test group name"}
            ],
        }

        result = self.json_patch(f"/scim/v2/Groups/{test_group.id}", payload, **self.scim_headers())
        self.assertEqual(result.status_code, 200)

        test_group.refresh_from_db()
        self.assertEqual(test_group.name, "New test group name")

        output_data = orjson.loads(result.content)
        expected_response_schema = self.generate_group_schema(test_group)
        self.assertEqual(output_data, expected_response_schema)

        # Next try editing members.
        payload = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            "Operations": [
                {
                    "op": "replace",
                    "path": "members",
                    "value": [
                        {"value": str(hamlet.id)},
                        {"value": str(othello.id)},
                    ],
                }
            ],
        }
        result = self.json_patch(f"/scim/v2/Groups/{test_group.id}", payload, **self.scim_headers())
        self.assertEqual(result.status_code, 200)

        self.assertEqual(set(get_user_group_direct_member_ids(test_group)), {hamlet.id, othello.id})

        output_data = orjson.loads(result.content)
        expected_response_schema = self.generate_group_schema(test_group)
        self.assertEqual(output_data, expected_response_schema)

        # The operation might also specify the attributes to replace by passing a dict
        # in the "value" key, instead of providing a "path".
        payload = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            "Operations": [
                {
                    "op": "replace",
                    "value": {"id": str(test_group.id), "displayName": "New test group name 2"},
                }
            ],
        }

        result = self.json_patch(f"/scim/v2/Groups/{test_group.id}", payload, **self.scim_headers())
        self.assertEqual(result.status_code, 200)

        test_group.refresh_from_db()
        self.assertEqual(test_group.name, "New test group name 2")

        output_data = orjson.loads(result.content)
        expected_response_schema = self.generate_group_schema(test_group)
        self.assertEqual(output_data, expected_response_schema)

        # Finally, update both SCIM attributes (displayName and members) in a single operation.
        payload = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            "Operations": [
                {
                    "op": "replace",
                    "value": {
                        "id": str(test_group.id),
                        "displayName": "New test group name 3",
                        "members": [
                            {"value": str(hamlet.id)},
                            {"value": str(othello.id)},
                            {"value": str(desdemona.id)},
                        ],
                    },
                }
            ],
        }
        result = self.json_patch(f"/scim/v2/Groups/{test_group.id}", payload, **self.scim_headers())
        self.assertEqual(result.status_code, 200)

        test_group.refresh_from_db()
        self.assertEqual(test_group.name, "New test group name 3")
        self.assertEqual(
            set(get_user_group_direct_member_ids(test_group)), {hamlet.id, othello.id, desdemona.id}
        )

    def test_pathless_patch_applies_group_attributes_in_request_order(self) -> None:
        rename = AuditLogEventType.USER_GROUP_NAME_CHANGED
        remove = AuditLogEventType.USER_GROUP_DIRECT_USER_MEMBERSHIP_REMOVED
        add = AuditLogEventType.USER_GROUP_DIRECT_USER_MEMBERSHIP_ADDED
        initial = self.example_user("hamlet")
        replacement = self.example_user("othello")
        for index, name_first, expected in (
            (1, True, [rename, remove, add]),
            (2, False, [remove, add, rename]),
        ):
            with self.subTest(name_first=name_first):
                group = check_add_user_group(
                    self.realm, f"Original group {index}", [initial], acting_user=initial
                )
                last_audit_id = RealmAuditLog.objects.latest("id").id
                name = f"Updated group {index}"
                members = [{"value": str(replacement.id)}]
                attributes: dict[str, object] = (
                    {"displayName": name, "members": members}
                    if name_first
                    else {"members": members, "displayName": name}
                )
                result = self.json_patch(
                    f"/scim/v2/Groups/{group.id}",
                    {
                        "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
                        "Operations": [
                            {"op": "replace", "value": {"id": str(group.id), **attributes}}
                        ],
                    },
                    **self.scim_headers(),
                )
                self.assertEqual(result.status_code, 200)
                group.refresh_from_db()
                self.assertEqual(group.name, name)
                self.assertEqual(set(get_user_group_direct_member_ids(group)), {replacement.id})
                self.assertEqual(orjson.loads(result.content), self.generate_group_schema(group))
                self.assertEqual(
                    list(
                        RealmAuditLog.objects.filter(
                            modified_user_group=group, id__gt=last_audit_id
                        )
                        .order_by("id")
                        .values_list("event_type", flat=True)
                    ),
                    expected,
                )

    def test_patch_add_user_wrong_realm(self) -> None:
        realm = get_realm("zulip")
        hamlet = self.example_user("hamlet")
        mit_user = self.mit_user("sipbtest")
        desdemona = self.example_user("desdemona")
        othello = self.example_user("othello")

        test_group = check_add_user_group(
            realm, "Test group", [hamlet, desdemona], acting_user=desdemona
        )

        payload = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            "Operations": [
                {
                    "op": "add",
                    "path": "members",
                    "value": [
                        {"value": str(othello.id)},
                        # Also include an id of a user from a different realm.
                        {"value": str(mit_user.id)},
                    ],
                }
            ],
        }

        result = self.json_patch(f"/scim/v2/Groups/{test_group.id}", payload, **self.scim_headers())
        self.assertEqual(
            orjson.loads(result.content),
            {
                "schemas": ["urn:ietf:params:scim:api:messages:2.0:Error"],
                "detail": "Users outside of the realm can't be removed or added to the group",
                "status": 400,
            },
        )

        payload = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            "Operations": [
                {
                    "op": "add",
                    "path": "members",
                    "value": [
                        # Try a request with just the id of a user from a different realm.
                        {"value": str(mit_user.id)},
                    ],
                }
            ],
        }

        result = self.json_patch(f"/scim/v2/Groups/{test_group.id}", payload, **self.scim_headers())
        self.assertEqual(
            orjson.loads(result.content),
            {
                "schemas": ["urn:ietf:params:scim:api:messages:2.0:Error"],
                "detail": "Users outside of the realm can't be removed or added to the group",
                "status": 400,
            },
        )

        # The requests failed, so there's no change in memberships.
        self.assertEqual(
            set(get_user_group_direct_member_ids(test_group)),
            {hamlet.id, desdemona.id},
        )

    def test_patch_add_invalid_user_id(self) -> None:
        realm = get_realm("zulip")
        hamlet = self.example_user("hamlet")
        desdemona = self.example_user("desdemona")
        othello = self.example_user("othello")

        test_group = check_add_user_group(
            realm, "Test group", [hamlet, desdemona], acting_user=desdemona
        )

        payload = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            "Operations": [
                {
                    "op": "add",
                    "path": "members",
                    "value": [
                        {"value": str(othello.id)},
                        # Also include an id that doesn't match any user.
                        {"value": "987654321"},
                    ],
                }
            ],
        }

        result = self.json_patch(f"/scim/v2/Groups/{test_group.id}", payload, **self.scim_headers())
        self.assertEqual(
            orjson.loads(result.content),
            {
                "schemas": ["urn:ietf:params:scim:api:messages:2.0:Error"],
                "detail": "Invalid user ids found in the request: {987654321}",
                "status": 400,
            },
        )

        # The request failed, so there's no change in memberships.
        self.assertEqual(
            set(get_user_group_direct_member_ids(test_group)),
            {hamlet.id, desdemona.id},
        )

    def test_cant_edit_system_groups(self) -> None:
        """
        Verifies that system groups are not allowed to be managed by SCIM requests.
        """
        realm = get_realm("zulip")
        system_group = NamedUserGroup.objects.get(realm_for_sharding=realm, name="role:owners")

        payload = {
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            "Operations": [
                {"op": "replace", "path": "displayName", "value": "New test group name"}
            ],
        }

        result = self.json_patch(
            f"/scim/v2/Groups/{system_group.id}", payload, **self.scim_headers()
        )
        self.assertEqual(
            orjson.loads(result.content),
            {
                "schemas": ["urn:ietf:params:scim:api:messages:2.0:Error"],
                "detail": "Group role:owners can't be managed by SCIM.",
                "status": 400,
            },
        )
        system_group.refresh_from_db()
        self.assertEqual(system_group.name, "role:owners")

        result = self.json_put(
            f"/scim/v2/Groups/{system_group.id}",
            {
                "schemas": ["urn:ietf:params:scim:schemas:core:2.0:Group"],
                "displayName": "New test group name",
                "members": [{"value": str(self.example_user("hamlet").id)}],
            },
            **self.scim_headers(),
        )
        self.assertEqual(result.status_code, 400)
        self.assertEqual(
            orjson.loads(result.content),
            {
                "schemas": ["urn:ietf:params:scim:api:messages:2.0:Error"],
                "detail": "Group role:owners can't be managed by SCIM.",
                "status": 400,
            },
        )
        system_group.refresh_from_db()
        self.assertEqual(system_group.name, "role:owners")

        result = self.client_delete(f"/scim/v2/Groups/{system_group.id}", **self.scim_headers())
        self.assertEqual(
            orjson.loads(result.content),
            {
                "schemas": ["urn:ietf:params:scim:api:messages:2.0:Error"],
                "detail": "Group role:owners can't be managed by SCIM.",
                "status": 400,
            },
        )
        self.assertTrue(
            NamedUserGroup.objects.filter(realm_for_sharding=realm, name="role:owners").exists()
        )

        payload = {
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:Group"],
            "displayName": "role:doesntexistyet",
            "members": [],
        }
        original_group_count = NamedUserGroup.objects.count()
        result = self.client_post(
            "/scim/v2/Groups", payload, content_type="application/json", **self.scim_headers()
        )
        self.assertEqual(
            orjson.loads(result.content),
            {
                "schemas": ["urn:ietf:params:scim:api:messages:2.0:Error"],
                "detail": "User group name cannot start with 'role:'.",
                "status": 400,
            },
        )
        self.assertEqual(original_group_count, NamedUserGroup.objects.count())

    def test_endpoints_disabled(self) -> None:
        with self.assertLogs("django.request", "ERROR") as m:
            result = self.client_post(
                "/scim/v2/Groups/.search",
                {},
                content_type="application/json",
                **self.scim_headers(),
            )
            self.assertEqual(result.status_code, 501)
            self.assertEqual(
                m.output, ["ERROR:django.request:Not Implemented: /scim/v2/Groups/.search"]
            )

    def test_delete(self) -> None:
        # The DELETE endpoint is currently disabled.

        realm = get_realm("zulip")
        hamlet = self.example_user("hamlet")
        desdemona = self.example_user("desdemona")

        test_group = check_add_user_group(
            realm, "Test group", [hamlet, desdemona], acting_user=desdemona
        )

        with self.assertLogs("django.request", "ERROR") as m:
            result = self.client_delete(f"/scim/v2/Groups/{test_group.id}", **self.scim_headers())
            self.assertEqual(result.status_code, 501)
            self.assertEqual(
                m.output, [f"ERROR:django.request:Not Implemented: /scim/v2/Groups/{test_group.id}"]
            )


class TestRemainingUnsupportedSCIMFeatures(SCIMTestCase):
    def test_endpoints_disabled(self) -> None:
        for url in [
            "/scim/v2/",
            "/scim/v2/.search",
            "/scim/v2/Bulk",
            "/scim/v2/Me",
            "/scim/v2/ResourceTypes",
            "/scim/v2/Schemas",
            "/scim/v2/ServiceProviderConfig",
        ]:
            with self.assertLogs("django.request", "ERROR") as m:
                result = self.client_get(url, {}, **self.scim_headers())
            self.assertEqual(result.status_code, 501)
            self.assertEqual(m.output, [f"ERROR:django.request:Not Implemented: {url}"])
