import json
from unittest.mock import patch

from zerver.lib import native_channel_payload
from zerver.lib.streams import stream_to_dict
from zerver.lib.test_classes import ZulipTestCase
from zerver.lib.types import UserGroupMembersData


class ModelStreamRowRustTest(ZulipTestCase):
    def test_selected_model_stream_matches_bytes_in_both_traffic_modes(self) -> None:
        backend = native_channel_payload._model_stream_backend
        if backend is None:
            self.skipTest("Native model channel row is unavailable")
        realm = self.example_user("hamlet").realm
        stream = self.make_stream("model-payload-synthetic", realm=realm)
        groups = {stream.can_subscribe_group_id: UserGroupMembersData([3, 4], [8])}
        for traffic in (None, {stream.id: 18}):
            with patch.object(native_channel_payload, "_model_stream_backend", None):
                expected = stream_to_dict(stream, traffic, groups)
            with patch.object(
                backend,
                "assemble_prepared_model_stream_row",
                wraps=backend.assemble_prepared_model_stream_row,
            ) as native:
                actual = stream_to_dict(stream, traffic, groups)
            native.assert_called_once()
            self.assertEqual(json.dumps(actual), json.dumps(expected))
            self.assertEqual(actual["stream_id"], stream.id)
