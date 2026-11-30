from unittest.mock import patch

from django.test import SimpleTestCase

from zerver.actions import alert_words as actions


class AlertWordsDeliveryRustTest(SimpleTestCase):
    def test_same_fields_order_and_list_ownership(self) -> None:
        native_event = actions._build_prepared_alert_words_event
        native_payload = actions._build_prepared_alert_words_payload
        if native_event is None or native_payload is None:
            self.skipTest("Native alert words delivery is unavailable")

        for words in ([], ["آگاه", "same 🧩", "same 🧩"]):
            with (
                self.subTest(words=words),
                patch.object(
                    actions, "_build_prepared_alert_words_event", wraps=native_event
                ) as event,
                patch.object(
                    actions, "_build_prepared_alert_words_payload", wraps=native_payload
                ) as payload,
            ):
                assembled = actions._alert_words_event(words)
                self.assertEqual(
                    assembled.model_dump(), {"type": "alert_words", "alert_words": words}
                )
                self.assertIsNot(assembled.alert_words, words)
                self.assertIs(actions.alert_words_payload(words)["alert_words"], words)
                event.assert_called_once()
                payload.assert_called_once()
