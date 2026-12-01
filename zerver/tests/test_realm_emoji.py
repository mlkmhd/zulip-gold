import os
from base64 import b64encode
from contextlib import ExitStack, nullcontext
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest import mock
from unittest.mock import patch
from urllib.parse import urlsplit

import orjson
from django.conf import settings
from django.contrib.sessions.backends.db import SessionStore
from django.test import LiveServerTestCase

from zerver.actions.create_realm import do_create_realm
from zerver.actions.create_user import do_create_user
from zerver.actions.realm_emoji import check_add_realm_emoji
from zerver.actions.realm_settings import (
    do_change_realm_permission_group_setting,
    do_set_realm_property,
)
from zerver.actions.user_groups import check_add_user_group
from zerver.lib.cache import cache_delete
from zerver.lib.emoji import get_emoji_file_name
from zerver.lib.exceptions import JsonableError
from zerver.lib.test_classes import ZulipTestCase, ZulipTransactionTestCase
from zerver.lib.test_helpers import get_test_image_file
from zerver.lib.test_rust_http import request_test_http, rust_http_service
from zerver.lib.thumbnail import BadImageError
from zerver.lib.upload.local import LocalUploadBackend
from zerver.lib.upload.s3 import S3UploadBackend
from zerver.models import NamedUserGroup, RealmEmoji, UserProfile
from zerver.models.groups import SystemGroups
from zerver.models.realm_emoji import get_all_custom_emoji_for_realm_cache_key
from zerver.models.realms import get_realm


class RealmEmojiReadHTTPTest(ZulipTransactionTestCase, LiveServerTestCase):
    def test_list_emoji_parity_with_rust(self) -> None:
        user = self.example_user("othello")
        external = self.mit_user("sipbtest")
        django_port = urlsplit(self.live_server_url).port
        assert django_port is not None
        api = "/api/v1/realm/emoji"
        web = "/json/realm/emoji"
        cache_key = get_all_custom_emoji_for_realm_cache_key(user.realm_id)
        token = b64encode(f"{user.delivery_email}:{user.api_key}".encode()).decode()
        basic = {"Authorization": f"Basic {token}"}

        with TemporaryDirectory() as directory, ExitStack() as cleanup:
            session = SessionStore()
            session.update(
                {
                    "_auth_user_id": str(user.id),
                    "_auth_user_backend": "zproject.backends.DevAuthBackend",
                    "_auth_user_hash": user.get_session_auth_hash(),
                }
            )
            session.create()
            cleanup.callback(session.delete)
            cleanup.callback(cache_delete, cache_key)
            animated = RealmEmoji.objects.create(
                name="animated",
                realm=user.realm,
                author=user,
                file_name="animated.v1.gif",
                is_animated=True,
                deactivated=True,
            )
            pending = RealmEmoji.objects.create(name="pending", realm=user.realm, author=user)
            foreign = RealmEmoji.objects.create(
                name="foreign",
                realm=external.realm,
                author=external,
                file_name="other.png",
            )
            for fixture in (animated, pending, foreign):
                cleanup.callback(fixture.delete)
            secret = Path(directory) / "secret"
            secret.write_text(settings.SECRET_KEY)
            with self.settings(
                S3_AVATAR_BUCKET="avatars",
                S3_AUTH_UPLOADS_BUCKET="uploads",
                S3_KEY="test-key",
                S3_SECRET_KEY="test-secret",
                S3_REGION="us-east-1",
                S3_AVATAR_PUBLIC_URL_PREFIX="https://cdn.example.test/storage/avatars",
            ):
                backends = (LocalUploadBackend(), S3UploadBackend())
            for storage in backends:
                base = storage.get_public_upload_root_url()
                with (
                    self.subTest(base=base),
                    mock.patch("zerver.lib.upload._upload_backend", storage),
                ):
                    cache_delete(cache_key)
                    service = (
                        rust_http_service(
                            {
                                "ZULIP_RUST_EMOJI_URL_BASE": base,
                                "ZULIP_RUST_DJANGO_SECRET_KEY_FILE": str(secret),
                                "ZULIP_RUST_DJANGO_AUTH_BACKENDS": orjson.dumps(
                                    settings.AUTHENTICATION_BACKENDS
                                ).decode(),
                            }
                        )
                        if os.environ.get("ZULIP_RUST_HTTP_BIN")
                        else nullcontext(None)
                    )
                    with service as rust_port:
                        cookie = {"Cookie": f"{settings.SESSION_COOKIE_NAME}={session.session_key}"}

                        def check(
                            method: str, path: str, headers: dict[str, str], status: int
                        ) -> bytes:
                            django = request_test_http(
                                django_port, method, user.realm.host, headers, path
                            )
                            self.assertEqual(django[0], status, django[1])
                            if rust_port is not None:
                                rust = request_test_http(
                                    rust_port, method, user.realm.host, headers, path
                                )
                                self.assertEqual((rust[0], rust[2]), (django[0], django[2]))
                                if method == "GET" and status == 200:
                                    self.assertEqual(orjson.loads(rust[1]), orjson.loads(django[1]))
                                else:
                                    self.assertEqual(rust[1], django[1])
                            return django[1]

                        for path, headers in ((api, basic), (web, cookie)):
                            data = orjson.loads(check("GET", path + "?ignored=1", headers, 200))[
                                "emoji"
                            ]
                            self.assertEqual(
                                data[str(animated.id)],
                                {
                                    "id": str(animated.id),
                                    "name": animated.name,
                                    "source_url": f"{base}{user.realm_id}/emoji/images/animated.v1.gif",
                                    "deactivated": True,
                                    "author_id": user.id,
                                    "still_url": f"{base}{user.realm_id}/emoji/images/still/animated.v1.png",
                                },
                            )
                            self.assertNotIn(str(pending.id), data)
                            self.assertNotIn(str(foreign.id), data)
                            self.assertIsNone(
                                next(row for row in data.values() if row["name"] == "green_tick")[
                                    "still_url"
                                ]
                            )
                            self.assertEqual(check("HEAD", path, headers, 200), b"")
                            check("GET", path, {}, 401)
                        animated.deactivated = False
                        animated.save(update_fields=["deactivated"])
                        data = orjson.loads(check("GET", api, basic, 200))["emoji"]
                        self.assertFalse(data[str(animated.id)]["deactivated"])
                        animated.deactivated = True
                        animated.save(update_fields=["deactivated"])


class RealmEmojiTest(ZulipTestCase):
    def create_test_emoji(self, name: str, author: UserProfile) -> RealmEmoji:
        with get_test_image_file("img.png") as img_file:
            realm_emoji = check_add_realm_emoji(
                realm=author.realm,
                name=name,
                author=author,
                image_file=img_file,
                content_type="image/png",
            )
        return realm_emoji

    def test_native_emoji_rows_keep_still_url_and_finished_uploads(self) -> None:
        from zerver.models import realm_emoji as emoji_model

        render = emoji_model._render_prepared_realm_emoji_row
        index = emoji_model._index_prepared_realm_emoji_rows
        projected = emoji_model._render_projected_realm_emoji_rows
        if not callable(render) or not callable(index) or not callable(projected):
            self.skipTest("Rust realm emoji payload renderer is unavailable")
        author = self.example_user("iago")
        animated = RealmEmoji.objects.create(
            realm=author.realm,
            author=author,
            name="animated_demo",
            file_name="demo.gif",
            is_animated=True,
            deactivated=True,
        )
        pending = RealmEmoji.objects.create(realm=author.realm, author=author, name="pending_demo")

        def fixture_url(filename: str, realm_id: int, *, still: bool = False) -> str:
            kind = "still" if still else "image"
            return f"/fixture/{realm_id}/{kind}/{filename}"

        realm_id = author.realm_id
        with patch("zerver.lib.upload.get_emoji_url", side_effect=fixture_url):
            with (
                patch.object(emoji_model, "_render_prepared_realm_emoji_row", None),
                patch.object(emoji_model, "_index_prepared_realm_emoji_rows", None),
            ):
                expected = emoji_model.get_all_custom_emoji_for_realm_uncached(realm_id)
            with (
                patch.object(
                    emoji_model, "_render_prepared_realm_emoji_row", wraps=render
                ) as render_call,
                patch.object(
                    emoji_model, "_index_prepared_realm_emoji_rows", wraps=index
                ) as index_call,
            ):
                actual = emoji_model.get_all_custom_emoji_for_realm_uncached(realm_id)
            index_call.assert_called_once()
            self.assertEqual(render_call.call_count, len(expected))
            with (
                patch.object(
                    emoji_model, "_render_projected_realm_emoji_rows", wraps=projected
                ) as projected_call,
                self.assert_database_query_count(1),
            ):
                compact = emoji_model.get_all_custom_emoji_for_realm_uncached(realm_id)
            projected_call.assert_called_once()
            self.assertEqual(orjson.dumps(compact), orjson.dumps(expected))

        self.assertEqual(actual, expected)
        self.assertEqual(list(actual), list(expected))
        self.assertNotIn(str(pending.id), actual)
        self.assertEqual(
            actual[str(animated.id)]["still_url"], f"/fixture/{realm_id}/still/demo.gif"
        )
        self.assertTrue(actual[str(animated.id)]["deactivated"])

    def test_list(self) -> None:
        emoji_author = self.example_user("iago")
        self.login_user(emoji_author)
        self.create_test_emoji("my_emoji", emoji_author)

        result = self.client_get("/json/realm/emoji")
        response_dict = self.assert_json_success(result)
        self.assert_length(response_dict["emoji"], 2)

    def test_list_admins_only(self) -> None:
        # Test that realm emoji list is public
        self.login("othello")
        realm = get_realm("zulip")
        administrators_system_group = NamedUserGroup.objects.get(
            name=SystemGroups.ADMINISTRATORS, realm_for_sharding=realm, is_system_group=True
        )
        do_change_realm_permission_group_setting(
            realm,
            "can_add_custom_emoji_group",
            administrators_system_group,
            acting_user=None,
        )

        result = self.client_get("/json/realm/emoji")
        content = self.assert_json_success(result)
        self.assert_length(content["emoji"], 1)

    def test_upload(self) -> None:
        user = self.example_user("iago")
        email = user.email
        self.login_user(user)
        with get_test_image_file("img.png") as fp1:
            emoji_data = {"f1": fp1}
            result = self.client_post("/json/realm/emoji/my_emoji", info=emoji_data)
        self.assert_json_success(result)
        self.assertEqual(200, result.status_code)
        realm_emoji = RealmEmoji.objects.get(name="my_emoji")
        self.assertEqual(realm_emoji.author.email, email)

        result = self.client_get("/json/realm/emoji")
        content = self.assert_json_success(result)
        self.assert_length(content["emoji"], 2)
        test_emoji = content["emoji"][str(realm_emoji.id)]
        self.assertIn("author_id", test_emoji)
        author = UserProfile.objects.get(id=test_emoji["author_id"])
        self.assertEqual(author.email, email)

    def test_override_built_in_emoji_by_admin(self) -> None:
        # Test that only administrators can override built-in emoji.
        self.login("othello")
        with get_test_image_file("img.png") as fp1:
            emoji_data = {"f1": fp1}
            result = self.client_post("/json/realm/emoji/laughing", info=emoji_data)
        self.assert_json_error(
            result,
            "Only administrators can override default emoji.",
        )

        user = self.example_user("iago")
        email = user.email
        self.login_user(user)
        with get_test_image_file("img.png") as fp1:
            emoji_data = {"f1": fp1}
            result = self.client_post("/json/realm/emoji/smile", info=emoji_data)
        self.assert_json_success(result)
        self.assertEqual(200, result.status_code)
        realm_emoji = RealmEmoji.objects.get(name="smile")
        self.assertEqual(realm_emoji.author.email, email)

    def test_realm_emoji_repr(self) -> None:
        realm_emoji = RealmEmoji.objects.get(name="green_tick")
        file_name = get_emoji_file_name("image/png", realm_emoji.id)
        self.assertEqual(
            repr(realm_emoji),
            f"<RealmEmoji: zulip: {realm_emoji.id} green_tick False {file_name}>",
        )

    def test_upload_exception(self) -> None:
        self.login("iago")
        with get_test_image_file("img.png") as fp1:
            emoji_data = {"f1": fp1}
            result = self.client_post("/json/realm/emoji/my_em*oji", info=emoji_data)
        self.assert_json_error(
            result,
            "Emoji names must contain only lowercase English letters, digits, spaces, dashes, and underscores.",
        )

    def test_forward_slash_exception(self) -> None:
        self.login("iago")
        with get_test_image_file("img.png") as fp1:
            emoji_data = {"f1": fp1}
            result = self.client_post(
                "/json/realm/emoji/my/emoji/with/forward/slash/", info=emoji_data
            )
        self.assert_json_error(
            result,
            "Emoji names must contain only lowercase English letters, digits, spaces, dashes, and underscores.",
        )

    def test_upload_uppercase_exception(self) -> None:
        self.login("iago")
        with get_test_image_file("img.png") as fp1:
            emoji_data = {"f1": fp1}
            result = self.client_post("/json/realm/emoji/my_EMoji", info=emoji_data)
        self.assert_json_error(
            result,
            "Emoji names must contain only lowercase English letters, digits, spaces, dashes, and underscores.",
        )

    def test_upload_end_character_exception(self) -> None:
        self.login("iago")
        with get_test_image_file("img.png") as fp1:
            emoji_data = {"f1": fp1}
            result = self.client_post("/json/realm/emoji/my_emoji_", info=emoji_data)
        self.assert_json_error(result, "Emoji names must end with either a letter or digit.")

    def test_missing_name_exception(self) -> None:
        self.login("iago")
        with get_test_image_file("img.png") as fp1:
            emoji_data = {"f1": fp1}
            result = self.client_post("/json/realm/emoji/%20", info=emoji_data)
        self.assert_json_error(result, "Emoji name is missing")

    def test_user_settings_for_adding_custom_emoji(self) -> None:
        othello = self.example_user("othello")
        cordelia = self.example_user("cordelia")
        iago = self.example_user("iago")

        realm = othello.realm
        self.login_user(othello)

        self.set_user_role(othello, UserProfile.ROLE_MODERATOR)
        administrators_system_group = NamedUserGroup.objects.get(
            name=SystemGroups.ADMINISTRATORS, realm_for_sharding=realm, is_system_group=True
        )
        do_change_realm_permission_group_setting(
            realm,
            "can_add_custom_emoji_group",
            administrators_system_group,
            acting_user=None,
        )
        with get_test_image_file("img.png") as fp1:
            emoji_data = {"f1": fp1}
            result = self.client_post("/json/realm/emoji/my_emoji_1", info=emoji_data)
        self.assert_json_error(result, "Insufficient permission")

        self.set_user_role(othello, UserProfile.ROLE_REALM_ADMINISTRATOR)
        with get_test_image_file("img.png") as fp1:
            emoji_data = {"f1": fp1}
            result = self.client_post("/json/realm/emoji/my_emoji_1", info=emoji_data)
        self.assert_json_success(result)

        moderators_system_group = NamedUserGroup.objects.get(
            name=SystemGroups.MODERATORS, realm_for_sharding=realm, is_system_group=True
        )
        do_change_realm_permission_group_setting(
            realm,
            "can_add_custom_emoji_group",
            moderators_system_group,
            acting_user=None,
        )
        self.set_user_role(othello, UserProfile.ROLE_MEMBER)
        with get_test_image_file("img.png") as fp1:
            emoji_data = {"f1": fp1}
            result = self.client_post("/json/realm/emoji/my_emoji_2", info=emoji_data)
        self.assert_json_error(result, "Insufficient permission")

        self.set_user_role(othello, UserProfile.ROLE_MODERATOR)
        with get_test_image_file("img.png") as fp1:
            emoji_data = {"f1": fp1}
            result = self.client_post("/json/realm/emoji/my_emoji_2", info=emoji_data)
        self.assert_json_success(result)

        full_members_system_group = NamedUserGroup.objects.get(
            name=SystemGroups.FULL_MEMBERS, realm_for_sharding=realm, is_system_group=True
        )
        do_change_realm_permission_group_setting(
            realm,
            "can_add_custom_emoji_group",
            full_members_system_group,
            acting_user=None,
        )
        do_set_realm_property(othello.realm, "waiting_period_threshold", 100000, acting_user=None)
        self.set_user_role(othello, UserProfile.ROLE_MEMBER)

        with get_test_image_file("img.png") as fp1:
            emoji_data = {"f1": fp1}
            result = self.client_post("/json/realm/emoji/my_emoji_3", info=emoji_data)
        self.assert_json_error(result, "Insufficient permission")

        do_set_realm_property(othello.realm, "waiting_period_threshold", 0, acting_user=None)
        with get_test_image_file("img.png") as fp1:
            emoji_data = {"f1": fp1}
            result = self.client_post("/json/realm/emoji/my_emoji_3", info=emoji_data)
        self.assert_json_success(result)

        members_system_group = NamedUserGroup.objects.get(
            name=SystemGroups.MEMBERS, realm_for_sharding=realm, is_system_group=True
        )
        do_change_realm_permission_group_setting(
            realm,
            "can_add_custom_emoji_group",
            members_system_group,
            acting_user=None,
        )
        self.set_user_role(othello, UserProfile.ROLE_GUEST)
        with get_test_image_file("img.png") as fp1:
            emoji_data = {"f1": fp1}
            result = self.client_post("/json/realm/emoji/my_emoji_4", info=emoji_data)
        self.assert_json_error(result, "Not allowed for guest users")

        self.set_user_role(othello, UserProfile.ROLE_MEMBER)
        with get_test_image_file("img.png") as fp1:
            emoji_data = {"f1": fp1}
            result = self.client_post("/json/realm/emoji/my_emoji_4", info=emoji_data)
        self.assert_json_success(result)

        # Test for checking setting for non-system user group.
        user_group = check_add_user_group(
            realm, "newgroup", [othello, cordelia], acting_user=othello
        )
        do_change_realm_permission_group_setting(
            realm, "can_add_custom_emoji_group", user_group, acting_user=None
        )

        # Othello is in the allowed user group, so can add custom emoji.
        with get_test_image_file("img.png") as fp1:
            emoji_data = {"f1": fp1}
            result = self.client_post("/json/realm/emoji/my_emoji_5", info=emoji_data)
        self.assert_json_success(result)

        # Iago is not present in the allowed user group, so cannot add custom emoji.
        self.login_user(iago)
        with get_test_image_file("img.png") as fp1:
            emoji_data = {"f1": fp1}
            result = self.client_post("/json/realm/emoji/my_emoji_6", info=emoji_data)
        self.assert_json_error(result, "Insufficient permission")

        # Test for checking the setting for anonymous user group.
        anonymous_user_group = self.create_or_update_anonymous_group_for_setting(
            [othello],
            [administrators_system_group],
        )
        do_change_realm_permission_group_setting(
            realm,
            "can_add_custom_emoji_group",
            anonymous_user_group,
            acting_user=None,
        )

        # Iago is present in the `administrators_system_group` subgroup, so can add
        # custom emoji.
        with get_test_image_file("img.png") as fp1:
            emoji_data = {"f1": fp1}
            result = self.client_post("/json/realm/emoji/my_emoji_6", info=emoji_data)
        self.assert_json_success(result)

        # Othello is the direct member of the allowed anonymous user group, so can add
        # custom emoji.
        self.login_user(othello)
        with get_test_image_file("img.png") as fp1:
            emoji_data = {"f1": fp1}
            result = self.client_post("/json/realm/emoji/my_emoji_7", info=emoji_data)
        self.assert_json_success(result)

        # Cordelia is not present in the anonymous user group, so cannot add custom emoji.
        self.login_user(cordelia)
        with get_test_image_file("img.png") as fp1:
            emoji_data = {"f1": fp1}
            result = self.client_post("/json/realm/emoji/my_emoji_6", info=emoji_data)
        self.assert_json_error(result, "Insufficient permission")

    def test_delete(self) -> None:
        emoji_author = self.example_user("iago")
        self.login_user(emoji_author)
        realm_emoji = self.create_test_emoji("my_emoji", emoji_author)
        result = self.client_delete("/json/realm/emoji/my_emoji")
        self.assert_json_success(result)

        result = self.client_get("/json/realm/emoji")
        emojis = self.assert_json_success(result)["emoji"]
        # We only mark an emoji as deactivated instead of
        # removing it from the database.
        self.assert_length(emojis, 2)
        test_emoji = emojis[str(realm_emoji.id)]
        self.assertEqual(test_emoji["deactivated"], True)

    def test_delete_admin_or_author(self) -> None:
        # Admins can delete emoji added by others also.
        # Non-admins can only delete emoji they added themselves.
        emoji_author = self.example_user("othello")

        self.create_test_emoji("my_emoji_1", emoji_author)
        self.login_user(emoji_author)
        result = self.client_delete("/json/realm/emoji/my_emoji_1")
        self.assert_json_success(result)
        self.logout()

        self.create_test_emoji("my_emoji_2", emoji_author)
        self.login("iago")
        result = self.client_delete("/json/realm/emoji/my_emoji_2")
        self.assert_json_success(result)
        self.logout()

        self.create_test_emoji("my_emoji_3", emoji_author)
        self.login("cordelia")
        result = self.client_delete("/json/realm/emoji/my_emoji_3")
        self.assert_json_error(result, "Must be an organization administrator or emoji author")

    def test_delete_exception(self) -> None:
        self.login("iago")
        result = self.client_delete("/json/realm/emoji/invalid_emoji")
        self.assert_json_error(result, "Emoji 'invalid_emoji' does not exist", status_code=404)

    def test_multiple_upload(self) -> None:
        self.login("iago")
        with get_test_image_file("img.png") as fp1, get_test_image_file("img.png") as fp2:
            result = self.client_post("/json/realm/emoji/my_emoji", {"f1": fp1, "f2": fp2})
        self.assert_json_error(result, "You must upload exactly one file.")

    def test_emoji_upload_success(self) -> None:
        self.login("iago")
        with get_test_image_file("img.gif") as fp:
            result = self.client_post("/json/realm/emoji/my_emoji", {"file": fp})
        self.assert_json_success(result)

    def test_emoji_upload_resize_success(self) -> None:
        self.login("iago")
        with get_test_image_file("still_large_img.gif") as fp:
            result = self.client_post("/json/realm/emoji/my_emoji", {"file": fp})
        self.assert_json_success(result)

    def test_emoji_upload_file_size_error(self) -> None:
        self.login("iago")
        with get_test_image_file("img.png") as fp, self.settings(MAX_EMOJI_FILE_SIZE_MIB=0):
            result = self.client_post("/json/realm/emoji/my_emoji", {"file": fp})
        self.assert_json_error(result, "Uploaded file is larger than the allowed limit of 0 MiB")

    def test_emoji_upload_file_format_error(self) -> None:
        self.login("iago")
        with get_test_image_file("img.tif") as fp:
            result = self.client_post("/json/realm/emoji/my_emoji", {"file": fp})
        self.assert_json_error(result, "Invalid image format")

    def test_upload_already_existed_emoji(self) -> None:
        self.login("iago")
        with get_test_image_file("img.png") as fp1:
            emoji_data = {"f1": fp1}
            result = self.client_post("/json/realm/emoji/green_tick", info=emoji_data)
        self.assert_json_error(result, "A custom emoji with this name already exists.")

    def test_reupload(self) -> None:
        # A user should be able to reupload an emoji with same name.
        self.login("iago")
        with get_test_image_file("img.png") as fp1:
            emoji_data = {"f1": fp1}
            result = self.client_post("/json/realm/emoji/my_emoji", info=emoji_data)
        self.assert_json_success(result)

        result = self.client_delete("/json/realm/emoji/my_emoji")
        self.assert_json_success(result)

        with get_test_image_file("img.png") as fp1:
            emoji_data = {"f1": fp1}
            result = self.client_post("/json/realm/emoji/my_emoji", info=emoji_data)
        self.assert_json_success(result)

        result = self.client_get("/json/realm/emoji")
        emojis = self.assert_json_success(result)["emoji"]
        self.assert_length(emojis, 3)

    def test_failed_file_upload(self) -> None:
        self.login("iago")
        with (
            mock.patch(
                "zerver.lib.upload.local.write_local_file", side_effect=BadImageError(msg="Broken")
            ),
            get_test_image_file("img.png") as fp1,
        ):
            emoji_data = {"f1": fp1}
            result = self.client_post("/json/realm/emoji/my_emoji", info=emoji_data)
        self.assert_json_error(result, "Broken")

    def test_check_admin_realm_emoji(self) -> None:
        # Test that a user A is able to remove a realm emoji uploaded by him
        # and having same name as a deactivated realm emoji uploaded by some
        # other user B.
        emoji_author_1 = self.example_user("cordelia")
        self.create_test_emoji("test_emoji", emoji_author_1)
        self.login_user(emoji_author_1)
        result = self.client_delete("/json/realm/emoji/test_emoji")
        self.assert_json_success(result)

        emoji_author_2 = self.example_user("othello")
        self.create_test_emoji("test_emoji", emoji_author_2)
        self.login_user(emoji_author_2)
        result = self.client_delete("/json/realm/emoji/test_emoji")
        self.assert_json_success(result)

    def test_check_admin_different_realm_emoji(self) -> None:
        # Test that two different realm emojis in two different realms but
        # having same name can be administered independently.
        realm_1 = do_create_realm("test_realm", "test_realm")
        emoji_author_1 = do_create_user(
            "abc@example.com", password="abc", realm=realm_1, full_name="abc", acting_user=None
        )
        self.create_test_emoji("test_emoji", emoji_author_1)

        emoji_author_2 = self.example_user("othello")
        self.create_test_emoji("test_emoji", emoji_author_2)
        self.login_user(emoji_author_2)
        result = self.client_delete("/json/realm/emoji/test_emoji")
        self.assert_json_success(result)

    def test_upload_already_existed_emoji_in_check_add_realm_emoji(self) -> None:
        realm_1 = do_create_realm("test_realm", "test_realm")
        emoji_author = do_create_user(
            "abc@example.com", password="abc", realm=realm_1, full_name="abc", acting_user=None
        )
        emoji_name = "emoji_test"
        with get_test_image_file("img.png") as img_file:
            # Because we want to verify the IntegrityError handling
            # logic in check_add_realm_emoji rather than the primary
            # check in upload_emoji, we need to make this request via
            # that helper rather than via the API.
            check_add_realm_emoji(
                realm=emoji_author.realm,
                name=emoji_name,
                author=emoji_author,
                image_file=img_file,
                content_type="image/png",
            )
            with self.assertRaises(JsonableError):
                check_add_realm_emoji(
                    realm=emoji_author.realm,
                    name=emoji_name,
                    author=emoji_author,
                    image_file=img_file,
                    content_type="image/png",
                )
