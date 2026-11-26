from unittest import TestCase
from unittest.mock import Mock, call

from zerver.lib import muted_users as app


class MutedUserPreparedRowsRustTest(TestCase):
    def test_validation_and_timestamp_are_called_before_model_construction(self) -> None:
        render = app._render_prepared_muted_users
        if render is None:
            self.skipTest("requires the current native muted-user row renderer")
        callbacks = Mock()
        stamp = object()
        callbacks.require.return_value = stamp
        callbacks.convert.return_value = 12
        callbacks.model.return_value = {"id": 7, "timestamp": 12}
        rows = [{"muted_user_id": 7, "date_muted": stamp}]
        self.assertEqual(
            render(iter(rows), callbacks.model, callbacks.require, callbacks.convert),
            [{"id": 7, "timestamp": 12}],
        )
        self.assertEqual(
            callbacks.mock_calls,
            [call.require(stamp), call.convert(stamp), call.model(id=7, timestamp=12)],
        )
