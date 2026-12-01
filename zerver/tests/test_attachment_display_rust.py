from datetime import datetime, timezone
from unittest.mock import Mock, patch

from django.db.models import QuerySet

from zerver.lib import attachments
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

    def test_attachment_list_uses_native_without_extra_queries(self) -> None:
        native = attachments._serialize_prepared_attachment_models
        if native is None:
            self.skipTest("Native attachment list serializer is unavailable")
        user = self.example_user("hamlet")
        other = self.example_user("othello")
        date = datetime(1969, 12, 31, 23, 59, 59, 750000, tzinfo=timezone.utc)
        first, second, unrelated = Attachment.objects.bulk_create(
            [
                Attachment(
                    owner=owner,
                    realm=owner.realm,
                    file_name=name,
                    path_id=f"synthetic/attachments/{name}",
                    size=size,
                    create_time=date,
                )
                for owner, name, size in [
                    (user, "یادداشت🙂.txt", 5),
                    (user, "second.txt", 9),
                    (other, "unrelated.txt", 100),
                ]
            ]
        )
        first.messages.add(self.send_personal_message(user, other, "attachment fixture"))
        with (
            patch.object(attachments, "_serialize_prepared_attachment_models", None),
            patch.object(attachments, "_serialize_projected_attachment_models", None),
            self.assertNumQueries(2),
        ):
            expected = attachments.user_attachments(user)
        with (
            patch.object(
                attachments, "_serialize_prepared_attachment_models", wraps=native
            ) as serializer,
            patch.object(attachments, "_serialize_projected_attachment_models", None),
            self.assertNumQueries(2),
        ):
            actual = attachments.user_attachments(user)
        serializer.assert_called_once()
        self.assertEqual(
            [list(row.items()) for row in actual], [list(row.items()) for row in expected]
        )
        self.assertEqual({row["id"] for row in actual}, {first.id, second.id})
        self.assertNotIn(unrelated.id, [row["id"] for row in actual])
        self.assertEqual(native([], Attachment, None, int), [])
        projected = attachments._serialize_projected_attachment_models
        if not callable(projected):
            return
        with (
            patch.object(
                attachments, "_serialize_projected_attachment_models", wraps=projected
            ) as project,
            patch.object(attachments, "_serialize_prepared_attachment_models", wraps=native) as old,
            self.assertNumQueries(2),
        ):
            self.assertEqual(attachments.user_attachments(user), expected)
        project.assert_called_once()
        old.assert_not_called()
        self.assertIsInstance(project.call_args.args[0], QuerySet)
        formatter = Mock()
        self.assertIsNone(projected(iter([first]), QuerySet, Attachment, formatter, int))
        formatter.assert_not_called()

        def decline(models: QuerySet[Attachment], *unused: object) -> None:
            self.assertIsNotNone(next(iter(models), None))

        with (
            patch.object(
                attachments, "_serialize_projected_attachment_models", side_effect=decline
            ),
            self.assertNumQueries(2),
        ):
            self.assertEqual(attachments.user_attachments(user), expected)
