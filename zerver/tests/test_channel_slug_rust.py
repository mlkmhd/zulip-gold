from types import ModuleType, SimpleNamespace
from typing import SupportsIndex, cast
from unittest.mock import Mock, patch

from django.test import SimpleTestCase
from typing_extensions import override

from zerver.lib import url_encoding
from zerver.lib.types import UserDisplayRecipient
from zerver.lib.url_encoding import encode_channel, stream_message_url
from zerver.models import Realm, UserProfile


class ChannelSlugDjangoRustTest(SimpleTestCase):
    def test_matches_legacy_slug_with_whitespace_escaped_chars_and_ids(self) -> None:
        names = ["", "A  B", "A\u00a0B", "Z %./()", "سال نو 🙂", "one\tline", "\0"]
        ids = [-(2**63), -1, 0, 9, 2**63 - 1, 2**80]
        combinations = [
            (pk, name, operator) for pk in ids for name in names for operator in (False, True)
        ]
        with patch.object(url_encoding, "_rust_channel_narrow_slug", ModuleType("old")):
            expected = [encode_channel(*parts) for parts in combinations]
        self.assertEqual([encode_channel(*parts) for parts in combinations], expected)
        self.assertEqual(encode_channel(9, "A  B\u00a0.", True), "channel/9-A--B.C2.A0.2E")

    def test_lone_surrogates_and_subclasses_preserve_original_behavior(self) -> None:
        class CustomName(str):
            __slots__ = ()

            @override
            def replace(self, old: str, new: str, count: SupportsIndex = -1, /) -> str:
                return "changed/name"

        class CustomID(int):
            @override
            def __str__(self) -> str:
                return "custom"

        self.assertEqual(encode_channel(CustomID(9), CustomName("A B")), "custom-changed.2Fname")
        with self.assertRaises(UnicodeEncodeError) as error:
            encode_channel(9, "a \udfff")
        with (
            patch.object(url_encoding, "_rust_channel_narrow_slug", None),
            self.assertRaises(UnicodeEncodeError) as ref,
        ):
            encode_channel(9, "a \udfff")
        self.assertEqual(error.exception.args, ref.exception.args)

    def test_existing_bare_id_link_does_not_consult_the_label_formatter(self) -> None:
        disabled = Mock(side_effect=AssertionError("bare-ID link must not format the channel name"))
        message = {
            "id": 123,
            "stream_id": 9,
            "display_recipient": "Not part of the link",
            "topic": "A B",
        }
        with patch.object(url_encoding, "encode_channel", disabled):
            self.assertEqual(
                stream_message_url(
                    None, message, conversation_link=True, include_channel_name=False
                ),
                "#narrow/channel/9/topic/A.20B/with/123",
            )
        disabled.assert_not_called()

    def test_verified_extension_handles_the_actual_channel_message_link(self) -> None:
        native = url_encoding._rust_channel_narrow_slug
        if native is None:
            self.skipTest("requires the current native channel slug contract")
        message = {"id": 123, "stream_id": 9, "display_recipient": "A B", "topic": "five.ten"}
        with patch.object(
            native, "encode_narrow_channel", wraps=native.encode_narrow_channel
        ) as call:
            self.assertEqual(
                stream_message_url(None, message), "#narrow/channel/9-A-B/topic/five.2Eten/near/123"
            )
        call.assert_called_once_with(9, "A B", False)

    def test_named_stream_url_dispatch_excludes_the_id_only_route(self) -> None:
        native = url_encoding._build_prepared_named_stream_message_url
        if native is None:
            self.skipTest("requires the named stream message wheel contract")
        message = {
            "id": 123,
            "stream_id": 9,
            "display_recipient": "نام کانال",
            "topic": "نشانی آزمایشی",
        }
        with patch.object(url_encoding, "_build_prepared_named_stream_message_url", None):
            expected = stream_message_url(None, message, conversation_link=True)
        with patch.object(
            url_encoding, "_build_prepared_named_stream_message_url", wraps=native
        ) as build:
            self.assertEqual(stream_message_url(None, message, conversation_link=True), expected)
            build.assert_called_once()
            self.assertEqual(
                stream_message_url(None, message, include_channel_name=False),
                "#narrow/channel/9/topic/"
                + url_encoding.encode_hash_component("نشانی آزمایشی")
                + "/near/123",
            )
            self.assertEqual(build.call_count, 1)

    def test_personal_narrow_url_preserves_live_encoder_and_origin_order(self) -> None:
        seen = []

        class FakeRealm:
            @property
            def url(self) -> str:
                seen.append("origin")
                return "https://zulip.example"

        def encode(name: str, user_id: int) -> str:
            seen.append("slug")
            self.assertEqual((name, user_id), ("نام آزمایشی", 9))
            return "9-synthetic"

        with patch.object(url_encoding, "encode_user_full_name_and_id", encode):
            self.assertEqual(
                url_encoding.personal_narrow_url(
                    realm=cast(Realm, FakeRealm()), sender_id=9, sender_full_name="نام آزمایشی"
                ),
                "https://zulip.example/#narrow/dm/9-synthetic",
            )
        self.assertEqual(seen, ["origin", "slug"])

    def test_group_url_keeps_decoration_and_uses_only_the_other_ids(self) -> None:
        user = cast(
            UserProfile,
            SimpleNamespace(id=10, realm=SimpleNamespace(url="https://example.invalid")),
        )
        entries = cast(list[UserDisplayRecipient], [{"id": 30}, {"id": 10}, {"id": 20}])
        original = url_encoding.encode_user_ids
        with patch.object(url_encoding, "encode_user_ids", wraps=original) as encode:
            url = url_encoding.direct_message_group_narrow_url(user=user, display_recipient=entries)
        self.assertEqual(url, "https://example.invalid/#narrow/dm/20,30-group")
        encode.assert_called_once_with([30, 20])
        with patch.object(url_encoding, "_build_prepared_group_narrow_url", None):
            expected = url_encoding.direct_message_group_narrow_url(
                user=user, display_recipient=entries
            )
        self.assertEqual(url, expected)

    def test_small_dm_url_preserves_self_and_other_identity(self) -> None:
        native = url_encoding._build_prepared_small_dm_narrow_url
        if native is None:
            self.skipTest("Rust small DM URLs unavailable")
        user = cast(
            UserProfile,
            SimpleNamespace(
                id=10, full_name="نام من", realm=SimpleNamespace(url="https://example.invalid")
            ),
        )
        self_row = {"id": user.id, "full_name": "unused copy"}
        for other_name in ("", "نام آزمایشی", "with / punctuation", "other"):
            other_row = {"id": 20, "full_name": other_name}
            for rows in ([self_row], [self_row, other_row], [other_row, self_row]):
                recipients = cast(list[UserDisplayRecipient], rows)
                with self.subTest(rows=rows):
                    with patch.object(url_encoding, "_build_prepared_small_dm_narrow_url", None):
                        expected = url_encoding.direct_message_group_narrow_url(
                            user=user, display_recipient=recipients
                        )
                    with patch.object(
                        url_encoding, "_build_prepared_small_dm_narrow_url", wraps=native
                    ) as build:
                        self.assertEqual(
                            url_encoding.direct_message_group_narrow_url(
                                user=user, display_recipient=recipients
                            ),
                            expected,
                        )
                        build.assert_called_once()

    def test_small_dm_url_preserves_generator_errors(self) -> None:
        user = cast(UserProfile, SimpleNamespace(id=10, realm=SimpleNamespace()))
        repeated = cast(list[UserDisplayRecipient], [{"id": 10}, {"id": 10}])
        with self.assertRaises(StopIteration):
            url_encoding.direct_message_group_narrow_url(user=user, display_recipient=repeated)

        class InterruptedRow:
            def __getitem__(self, key: str) -> int:
                raise StopIteration

        broken = cast(list[UserDisplayRecipient], [InterruptedRow(), {"id": 20}])
        with self.assertRaisesRegex(RuntimeError, "generator raised StopIteration"):
            url_encoding.direct_message_group_narrow_url(user=user, display_recipient=broken)
