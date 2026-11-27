from datetime import datetime, timezone
from unittest.mock import patch

from zerver.lib.test_classes import ZulipTestCase
from zerver.models import Attachment
from zerver.models import messages as messages_model


class AttachmentDisplayRustTest(ZulipTestCase):
    def test_prepared_attachment_fields_keep_unicode_order_and_pre_epoch_time(self) -> None:
        backend = messages_model._rust_attachment_display
        if backend is None:
            self.skipTest("Prepared Rust attachment serialization unavailable")
        user = self.example_user("hamlet")
        attachment = Attachment.objects.create(
            owner=user,
            realm=user.realm,
            file_name="یادداشت🙂.txt",
            path_id="synthetic/prepared/test",
            size=1 << 30,
            create_time=datetime(1969, 12, 31, 23, 59, 59, 750000, tzinfo=timezone.utc),
        )
        linked = self.send_personal_message(user, self.example_user("othello"), "test attachment")
        attachment.messages.add(linked)
        for item in (
            attachment,
            Attachment.objects.prefetch_related("messages").get(id=attachment.id),
        ):
            with patch.object(messages_model, "_rust_attachment_display", None):
                reference = item.to_dict()
            with patch.object(
                backend,
                "project_prepared_attachment_fields",
                wraps=backend.project_prepared_attachment_fields,
            ) as witness:
                actual = item.to_dict()
            self.assertEqual(list(actual.items()), list(reference.items()))
            self.assertEqual(actual["message_ids"], [linked])
            witness.assert_called_once_with(
                item.id, item.file_name, item.path_id, 1 << 30, reference["create_time"], [linked]
            )

        values = [3, 3, 7]
        direct = backend.project_prepared_attachment_fields(
            None, "آ\ud800", "", 1 << 40, -1, values
        )
        self.assertIs(direct["message_ids"], values)
        self.assertEqual(direct["size"], 1 << 40)
        self.assertEqual(
            (direct["id"], direct["name"], direct["create_time"]), (None, "آ\ud800", -1)
        )
