import json
from datetime import timedelta
from typing import cast
from unittest.mock import patch

from django.utils.timezone import now as timezone_now

from zerver.lib import native_channel_payload
from zerver.lib.subscription_info import build_stream_dict_for_never_sub
from zerver.lib.test_classes import ZulipTestCase
from zerver.lib.types import RawStreamDict, UserGroupMembersData
from zerver.models import Stream


class NeverSubscribedPayloadRustTest(ZulipTestCase):
    def test_prepared_payload_exact_bytes_for_membership_and_traffic_variants(self) -> None:
        backend = native_channel_payload._never_subscribed_backend
        if backend is None:
            self.skipTest("Native never-subscribed payload is unavailable")
        raw = cast(
            RawStreamDict,
            {
                "creator_id": None,
                "date_created": timezone_now() - timedelta(days=32),
                "default_push_notifications": None,
                "description": "شرح",
                "first_message_id": None,
                "folder_id": None,
                "history_public_to_subscribers": True,
                "icon_key": None,
                "id": 67,
                "invite_only": False,
                "is_recently_active": True,
                "is_web_public": False,
                "message_retention_days": None,
                "name": "کانال",
                "rendered_description": "<p>شرح</p>",
                "stream_post_policy": Stream.STREAM_POST_POLICY_ADMINS,
                "subscriber_count": 2,
                "topics_policy": 0,
                "deactivated": True,
                **{name + "_id": 81 for name in Stream.stream_permission_group_settings},
            },
        )
        groups = {81: UserGroupMembersData(direct_members=[3, 7], direct_subgroups=[8])}
        for traffic in (None, {67: 56}):
            with patch.object(native_channel_payload, "_never_subscribed_backend", None):
                expected = build_stream_dict_for_never_sub(raw, traffic, groups)
            with patch.object(
                backend,
                "assemble_prepared_never_subscribed_channel",
                wraps=backend.assemble_prepared_never_subscribed_channel,
            ) as native:
                actual = build_stream_dict_for_never_sub(raw, traffic, groups)
            native.assert_called_once()
            self.assertIsNotNone(
                backend.assemble_prepared_never_subscribed_channel(*native.call_args.args)
            )
            self.assertEqual(json.dumps(actual), json.dumps(expected))
            self.assertTrue(actual["is_announcement_only"])
            self.assertTrue(actual["is_archived"])
