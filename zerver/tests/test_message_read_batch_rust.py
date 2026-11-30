from unittest.mock import patch

from zerver.lib import message_cache
from zerver.lib.test_classes import ZulipTestCase


class MessageReadBatchRustTest(ZulipTestCase):
    def test_hydrates_before_finalizing_without_changing_access_marker(self) -> None:
        native = message_cache._finish_prepared_message_read_batch
        if native is None:
            self.skipTest("Native message read batch orchestration is unavailable")
        realm = self.example_user("hamlet").realm

        def render() -> list[tuple[str, object]]:
            trail: list[tuple[str, object]] = []

            def senders(rows: list[dict[str, object]]) -> None:
                trail.append(("senders", [row["id"] for row in rows]))

            def recipients(rows: list[dict[str, object]]) -> None:
                trail.append(("recipients", [row["id"] for row in rows]))

            def finalize(row: dict[str, object], **kwargs: object) -> dict[str, object]:
                trail.append(("finalize", (row["id"], list(kwargs.items()))))
                return row

            rows = [{"id": 7}, {"id": 2, "can_access_sender": False}]
            with (
                patch.object(message_cache.MessageDict, "bulk_hydrate_sender_info", wraps=senders),
                patch.object(
                    message_cache.MessageDict, "bulk_hydrate_recipient_info", wraps=recipients
                ),
                patch.object(message_cache.MessageDict, "finalize_payload", wraps=finalize),
            ):
                message_cache.MessageDict.post_process_dicts(
                    rows,
                    apply_markdown=True,
                    client_gravatar=False,
                    allow_empty_topic_name=False,
                    realm=realm,
                    plain_reply_links=True,
                )
            return trail

        with patch.object(message_cache, "_finish_prepared_message_read_batch", None):
            expected = render()
        with patch.object(
            message_cache, "_finish_prepared_message_read_batch", wraps=native
        ) as finish:
            actual = render()
        finish.assert_called_once()
        self.assertEqual(actual, expected)
        self.assertEqual(
            [item[0] for item in actual], ["senders", "recipients", "finalize", "finalize"]
        )
