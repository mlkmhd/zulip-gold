import copy
from collections.abc import Iterable, Mapping
from datetime import datetime
from email.headerregistry import Address
from typing import Any, TypedDict, cast

import orjson

from zerver.lib import native_message_payload
from zerver.lib.avatar import get_avatar_field, get_avatar_for_inaccessible_user
from zerver.lib.cache import cache_set_many, cache_with_key, to_dict_cache_key, to_dict_cache_key_id
from zerver.lib.display_recipient import bulk_fetch_display_recipients
from zerver.lib.markdown import render_message_markdown, reply_links, topic_links
from zerver.lib.markdown import version as markdown_version
from zerver.lib.markdown.reply_links import plain_reply_link_fields
from zerver.lib.native_backend import is_exact_runtime_type, load_native_contract
from zerver.lib.query_helpers import query_for_ids
from zerver.lib.timestamp import datetime_to_timestamp
from zerver.lib.topic import DB_TOPIC_NAME, TOPIC_LINKS, TOPIC_NAME
from zerver.lib.types import DisplayRecipientT, EditHistoryEvent, UserDisplayRecipient
from zerver.models import Message, Reaction, Realm, Recipient, Stream, SubMessage, UserProfile
from zerver.models.realms import get_fake_email_domain

_REFERENCE_REPLY_FIELDS = plain_reply_link_fields

_raw_message_frames_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_RAW_MESSAGE_FRAMES", "PREPARED_RAW_MESSAGE_FRAMES_API"
)
_build_prepared_raw_message_frames = getattr(
    _raw_message_frames_backend, "build_prepared_raw_message_frames", None
)


_message_cache_map_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_MESSAGE_CACHE_MAP", "PREPARED_MESSAGE_CACHE_MAP_API"
)
_encode_prepared_message_cache_rows = getattr(
    _message_cache_map_backend, "encode_prepared_message_cache_rows", None
)
_index_prepared_message_cache_bytes = getattr(
    _message_cache_map_backend, "index_prepared_message_cache_bytes", None
)


class RawReactionRow(TypedDict):
    emoji_code: str
    emoji_name: str
    message_id: int
    reaction_type: str
    user_profile_id: int


_message_sender_hydration_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_MESSAGE_SENDER_HYDRATION", "PREPARED_MESSAGE_SENDER_HYDRATION_API"
)
_hydrate_prepared_message_senders = getattr(
    _message_sender_hydration_backend, "hydrate_prepared_message_senders", None
)


def _hydrate_selected_message_senders(
    messages: list[dict[str, Any]], senders: Mapping[int, Mapping[str, object]]
) -> None:
    native = _hydrate_prepared_message_senders
    if native is not None and native(messages, senders):
        return

    for obj in messages:
        sender_id = obj["sender_id"]
        user_row = senders[sender_id]
        obj["sender_full_name"] = user_row["full_name"]
        obj["sender_email"] = user_row["email"]
        obj["sender_delivery_email"] = user_row["delivery_email"]
        obj["sender_realm_str"] = user_row["realm__string_id"]
        obj["sender_avatar_source"] = user_row["avatar_source"]
        obj["sender_avatar_version"] = user_row["avatar_version"]
        obj["sender_is_mirror_dummy"] = user_row["is_mirror_dummy"]
        obj["sender_email_address_visibility"] = user_row["email_address_visibility"]


_message_recipient_hydration_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_MESSAGE_RECIPIENT_HYDRATION", "PREPARED_MESSAGE_RECIPIENT_HYDRATION_API"
)
_hydrate_prepared_message_recipient = getattr(
    _message_recipient_hydration_backend, "hydrate_prepared_message_recipient", None
)


_message_recipient_batch_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_MESSAGE_RECIPIENT_BATCH", "PREPARED_MESSAGE_RECIPIENT_BATCH_API"
)
_hydrate_prepared_message_recipient_batch = getattr(
    _message_recipient_batch_backend, "hydrate_prepared_message_recipient_batch", None
)


_message_sender_batch_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_MESSAGE_SENDER_BATCH", "PREPARED_MESSAGE_SENDER_BATCH_API"
)
_hydrate_prepared_message_sender_batch = getattr(
    _message_sender_batch_backend, "hydrate_prepared_message_sender_batch", None
)


def _get_selected_sender_rows(sender_ids: list[int]) -> Iterable[Mapping[str, Any]]:
    query = UserProfile.objects.values(
        "id",
        "full_name",
        "delivery_email",
        "email",
        "realm__string_id",
        "avatar_source",
        "avatar_version",
        "is_mirror_dummy",
        "email_address_visibility",
    )
    return query_for_ids(query, sender_ids, "zerver_userprofile.id")


_wide_message_batch_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_WIDE_MESSAGE_BATCH", "PREPARED_WIDE_MESSAGE_BATCH_API"
)
_build_prepared_wide_message_batch = getattr(
    _wide_message_batch_backend, "build_prepared_wide_message_batch", None
)


_message_read_batch_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_MESSAGE_READ_BATCH", "PREPARED_MESSAGE_READ_BATCH_API"
)
_finish_prepared_message_read_batch = getattr(
    _message_read_batch_backend, "finish_prepared_message_read_batch", None
)


_message_cache_model_rows_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_MESSAGE_CACHE_MODEL_ROWS", "PREPARED_MESSAGE_CACHE_MODEL_ROWS_API"
)
_build_prepared_message_cache_model_rows = getattr(
    _message_cache_model_rows_backend, "build_prepared_message_cache_model_rows", None
)


_message_internal_fields_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_MESSAGE_INTERNAL_FIELDS", "PREPARED_MESSAGE_INTERNAL_FIELDS_API"
)
_strip_prepared_message_internal_fields = getattr(
    _message_internal_fields_backend, "strip_prepared_message_internal_fields", None
)
_MESSAGE_INTERNAL_FIELDS = (
    "sender_realm_id",
    "sender_avatar_source",
    "sender_delivery_email",
    "sender_avatar_version",
    "recipient_type",
    "recipient_type_id",
    "sender_is_mirror_dummy",
    "sender_email_address_visibility",
)


def _strip_message_internal_fields(obj: dict[str, Any], keep_rendered_content: bool) -> None:
    native = _strip_prepared_message_internal_fields
    if (
        native is not None
        and is_exact_runtime_type(keep_rendered_content, bool)
        and native(obj, keep_rendered_content, _MESSAGE_INTERNAL_FIELDS)
    ):
        return
    if not keep_rendered_content:
        del obj["rendered_content"]
    for field in _MESSAGE_INTERNAL_FIELDS:
        del obj[field]
    if "can_access_sender" in obj:
        del obj["can_access_sender"]  # noqa: RUF051 - preserve dict subclass deletion


def sew_messages_and_reactions(
    messages: list[dict[str, Any]], reactions: list[dict[str, Any]]
) -> list[dict[str, Any]]:
    """Given an iterable of messages and reactions stitch reactions
    into messages.
    """
    native = native_message_payload.assemble_reactions(messages, reactions)
    if native is not None:
        return native

    # Add all messages with empty reaction item
    for message in messages:
        message["reactions"] = []

    # Convert list of messages into dictionary to make reaction stitching easy
    converted_messages = {message["id"]: message for message in messages}

    for reaction in reactions:
        converted_messages[reaction["message_id"]]["reactions"].append(reaction)

    return list(converted_messages.values())


def sew_messages_and_submessages(
    messages: list[dict[str, Any]], submessages: list[dict[str, Any]]
) -> None:
    if native_message_payload.assemble_submessages(messages, submessages):
        return

    # This is super similar to sew_messages_and_reactions.
    for message in messages:
        message["submessages"] = []

    message_dict = {message["id"]: message for message in messages}

    for submessage in submessages:
        message_id = submessage["message_id"]
        if message_id in message_dict:
            message = message_dict[message_id]
            message["submessages"].append(submessage)


def extract_message_dict(message_bytes: bytes) -> dict[str, Any]:
    return orjson.loads(message_bytes)


def stringify_message_dict(message_dict: dict[str, Any]) -> bytes:
    return orjson.dumps(message_dict)


@cache_with_key(to_dict_cache_key, timeout=3600 * 24, pickled_tupled=False)
def message_to_encoded_cache(message: Message) -> bytes:
    return MessageDict.messages_to_encoded_cache([message])[message.id]


def _index_message_cache_bytes(messages: dict[int, bytes]) -> dict[str, bytes]:
    native = _index_prepared_message_cache_bytes
    if native is not None:
        result = native(messages, to_dict_cache_key_id)
        if result is not None:
            return cast(dict[str, bytes], result)
    return {to_dict_cache_key_id(msg_id): msg for msg_id, msg in messages.items()}


def update_message_cache(
    changed_messages: Iterable[Message], realm_id: int | None = None
) -> dict[int, bytes]:
    """Updates the message as stored in the to_dict cache (for serving
    messages)."""
    changed_messages_to_dict = MessageDict.messages_to_encoded_cache(changed_messages, realm_id)
    cache_set_many(_index_message_cache_bytes(changed_messages_to_dict))
    return changed_messages_to_dict


def save_message_rendered_content(message: Message, content: str) -> str:
    rendering_result = render_message_markdown(message, content, realm=message.get_realm())
    message.rendered_content = rendering_result.rendered_content
    message.rendered_content_version = markdown_version
    message.save_rendered_content()
    return rendering_result.rendered_content


class ReactionDict:
    @staticmethod
    def build_dict_from_raw_db_row(row: RawReactionRow) -> dict[str, Any]:
        return {
            "emoji_name": row["emoji_name"],
            "emoji_code": row["emoji_code"],
            "reaction_type": row["reaction_type"],
            "user_id": row["user_profile_id"],
        }


_REFERENCE_STATUS_MESSAGE = Message.is_status_message
_REFERENCE_REACTION_ROW = ReactionDict.build_dict_from_raw_db_row


class MessageDict:
    """MessageDict is the core class responsible for marshalling Message
    objects obtained from the database into a format that can be sent
    to clients via the Zulip API, whether via `GET /messages`,
    outgoing webhooks, or other code paths. There are two core flows through
    which this class is used:

    * For just-sent messages, wide_dicts_for_new_messages constructs a
      wide dict for each message, containing all the data for the
      message and the related UserProfile models (sender_info and
      recipient_info); these dicts can be stored in queues, caches,
      etc., and then later turned into an API-format JSONable
      dictionary via finalize_payload.

    * When fetching messages from the database, we fetch their data in
      bulk using messages_for_ids, which makes use of caching, bulk
      fetches that skip the Django ORM, etc., to provide an optimized
      interface for fetching hundreds of thousands of messages from
      the database and then turning them into API-format JSON
      dictionaries.

    """

    @staticmethod
    def wide_dict(message: Message) -> dict[str, Any]:
        """
        The next two lines get the cacheable field related
        to our message object, with the side effect of
        populating the cache.
        """
        encoded_object_bytes = message_to_encoded_cache(message)
        obj = extract_message_dict(encoded_object_bytes)

        MessageDict.bulk_hydrate_sender_info([obj])
        MessageDict.bulk_hydrate_recipient_info([obj])

        return obj

    @staticmethod
    def wide_dicts_for_new_messages(
        messages: list[Message],
        realm_id: int,
        recipient_dm_user_ids: Mapping[int, set[int]],
    ) -> dict[int, dict[str, Any]]:
        encoded_messages = update_message_cache(messages, realm_id)
        native = _build_prepared_wide_message_batch
        if native is not None:
            result = native(
                encoded_messages,
                recipient_dm_user_ids,
                extract_message_dict,
                MessageDict.bulk_hydrate_sender_info,
                MessageDict.bulk_hydrate_recipient_info,
            )
            if result is not None:
                return cast(dict[int, dict[str, Any]], result)

        objs = [
            extract_message_dict(encoded_message) for encoded_message in encoded_messages.values()
        ]

        # The steps below are similar to what we do in
        # post_process_dicts(), except we don't call finalize_payload(),
        # since that step happens later in the queue processor.
        MessageDict.bulk_hydrate_sender_info(objs)
        MessageDict.bulk_hydrate_recipient_info(objs, recipient_dm_user_ids)

        return {obj["id"]: obj for obj in objs}

    @staticmethod
    def post_process_dicts(
        objs: list[dict[str, Any]],
        *,
        apply_markdown: bool,
        client_gravatar: bool,
        allow_empty_topic_name: bool,
        realm: Realm,
        plain_reply_links: bool = False,
    ) -> None:
        """
        NOTE: This function mutates the objects in
              the `objs` list, rather than making
              shallow copies.  It might be safer to
              make shallow copies here, but performance
              is somewhat important here, as we are
              often fetching hundreds of messages.
        """
        native = _finish_prepared_message_read_batch
        if native is not None and native(
            objs,
            realm,
            dict(
                apply_markdown=apply_markdown,
                client_gravatar=client_gravatar,
                allow_empty_topic_name=allow_empty_topic_name,
                skip_copy=True,
            ),
            plain_reply_links,
            (
                MessageDict.bulk_hydrate_sender_info,
                MessageDict.bulk_hydrate_recipient_info,
                MessageDict.finalize_payload,
            ),
        ):
            return

        MessageDict.bulk_hydrate_sender_info(objs)
        MessageDict.bulk_hydrate_recipient_info(objs)

        for obj in objs:
            can_access_sender = obj.get("can_access_sender", True)
            MessageDict.finalize_payload(
                obj,
                apply_markdown=apply_markdown,
                client_gravatar=client_gravatar,
                allow_empty_topic_name=allow_empty_topic_name,
                skip_copy=True,
                can_access_sender=can_access_sender,
                realm_host=realm.host,
                plain_reply_links=plain_reply_links,
            )

    @staticmethod
    def finalize_payload(
        obj: dict[str, Any],
        *,
        apply_markdown: bool,
        client_gravatar: bool,
        allow_empty_topic_name: bool,
        keep_rendered_content: bool = False,
        skip_copy: bool = False,
        can_access_sender: bool,
        realm_host: str,
        plain_reply_links: bool = False,
    ) -> dict[str, Any]:
        """
        By default, we make a shallow copy of the incoming dict to avoid
        mutation-related bugs.  Code paths that are passing a unique object
        can pass skip_copy=True to avoid this extra work.
        """
        if not skip_copy:
            obj = copy.copy(obj)

        # Compatibility code to change topic="" to topic=Message.EMPTY_TOPIC_FALLBACK_NAME
        # for older clients with no support for empty topic name.
        if (
            obj["recipient_type"] == Recipient.STREAM
            and obj["subject"] == ""
            and not allow_empty_topic_name
            and not native_message_payload.apply_prepared_legacy_message_topic(
                obj, Message.EMPTY_TOPIC_FALLBACK_NAME
            )
        ):
            obj["subject"] = Message.EMPTY_TOPIC_FALLBACK_NAME

        if obj["sender_email_address_visibility"] != UserProfile.EMAIL_ADDRESS_VISIBILITY_EVERYONE:
            # If email address of the sender is only available to administrators,
            # clients cannot compute gravatars, so we force-set it to false.
            # If we plumbed the current user's role, we could allow client_gravatar=True
            # here if the current user's role has access to the target user's email address.
            client_gravatar = False

        if not can_access_sender:
            # Enforce inability to access details of inaccessible
            # users. We should be able to remove the realm_host and
            # can_access_user plumbing to this function if/when we
            # shift the Zulip API to not send these denormalized
            # fields about message senders favor of just sending the
            # sender's user ID.
            obj["sender_full_name"] = str(UserProfile.INACCESSIBLE_USER_NAME)
            sender_id = obj["sender_id"]
            obj["sender_email"] = Address(
                username=f"user{sender_id}", domain=get_fake_email_domain(realm_host)
            ).addr_spec

        MessageDict.set_sender_avatar(obj, client_gravatar, can_access_sender)
        native_callbacks = (
            native_message_payload.has_content_finalizer()
            and is_exact_runtime_type(plain_reply_links, bool)
            and (
                not plain_reply_links
                or (
                    plain_reply_link_fields is _REFERENCE_REPLY_FIELDS
                    and reply_links.uses_reference_reply_renderer()
                )
            )
        )
        if not native_callbacks or not native_message_payload.finalize_content(
            obj,
            apply_markdown=apply_markdown,
            allow_empty_topic=allow_empty_topic_name,
            empty_topic_fallback=Message.EMPTY_TOPIC_FALLBACK_NAME,
            plain_reply_fields=plain_reply_link_fields if plain_reply_links else None,
        ):
            if apply_markdown:
                obj["content_type"] = "text/html"
                obj["content"] = obj["rendered_content"]
            else:
                obj["content_type"] = "text/x-markdown"

            if plain_reply_links:
                html_fields = ("content", "match_content") if apply_markdown else ("match_content",)
                obj.update(plain_reply_link_fields(obj, *html_fields))
                if "edit_history" in obj:
                    obj["edit_history"] = [
                        {**item, **plain_reply_link_fields(item, "prev_rendered_content")}
                        for item in obj["edit_history"]
                    ]

            for item in obj.get("edit_history", []):
                if "prev_rendered_content_version" in item:
                    del item["prev_rendered_content_version"]
                if not allow_empty_topic_name:
                    if "prev_topic" in item and item["prev_topic"] == "":
                        item["prev_topic"] = Message.EMPTY_TOPIC_FALLBACK_NAME
                    if "topic" in item and item["topic"] == "":
                        item["topic"] = Message.EMPTY_TOPIC_FALLBACK_NAME

        _strip_message_internal_fields(obj, keep_rendered_content)
        return obj

    @staticmethod
    def sew_submessages_and_reactions_to_msgs(
        messages: list[dict[str, Any]],
    ) -> list[dict[str, Any]]:
        msg_ids = [msg["id"] for msg in messages]
        submessages = SubMessage.get_raw_db_rows(msg_ids)
        sew_messages_and_submessages(messages, submessages)

        reactions = Reaction.get_raw_db_rows(msg_ids)
        return sew_messages_and_reactions(messages, reactions)

    @staticmethod
    def messages_to_encoded_cache(
        messages: Iterable[Message], realm_id: int | None = None
    ) -> dict[int, bytes]:
        messages_dict = MessageDict.messages_to_encoded_cache_helper(messages, realm_id)
        native = _encode_prepared_message_cache_rows
        if native is not None:
            result = native(messages_dict, stringify_message_dict)
            if result is not None:
                return cast(dict[int, bytes], result)
        return {msg["id"]: stringify_message_dict(msg) for msg in messages_dict}

    @staticmethod
    def messages_to_encoded_cache_helper(
        messages: Iterable[Message], realm_id: int | None = None
    ) -> list[dict[str, Any]]:
        # Near duplicate of the build_message_dict + get_raw_db_rows
        # code path that accepts already fetched Message objects
        # rather than message IDs.

        def get_rendering_realm_id(message: Message) -> int:
            # realm_id can differ among users, currently only possible
            # with cross realm bots.
            if realm_id is not None:
                return realm_id
            if message.recipient.type == Recipient.STREAM:
                return Stream.objects.get(id=message.recipient.type_id).realm_id
            return message.realm_id

        native = _build_prepared_message_cache_model_rows
        if native is not None:
            message_rows = cast(
                list[dict[str, Any]], native(messages, DB_TOPIC_NAME, get_rendering_realm_id)
            )
        else:
            message_rows = [
                {
                    "id": message.id,
                    DB_TOPIC_NAME: message.topic_name(),
                    "date_sent": message.date_sent,
                    "last_edit_time": message.last_edit_time,
                    "edit_history": message.edit_history,
                    "content": message.content,
                    "rendered_content": message.rendered_content,
                    "rendered_content_version": message.rendered_content_version,
                    "recipient_id": message.recipient.id,
                    "recipient__type": message.recipient.type,
                    "recipient__type_id": message.recipient.type_id,
                    "rendering_realm_id": get_rendering_realm_id(message),
                    "sender_id": message.sender.id,
                    "sending_client__name": message.sending_client.name,
                    "sender__realm_id": message.sender.realm_id,
                }
                for message in messages
            ]

        MessageDict.sew_submessages_and_reactions_to_msgs(message_rows)
        return MessageDict.build_dicts_from_raw_db_rows(message_rows)

    @staticmethod
    def ids_to_dict(needed_ids: list[int]) -> list[dict[str, Any]]:
        # This is a special purpose function optimized for
        # callers like get_messages_backend().
        fields = [
            "id",
            DB_TOPIC_NAME,
            "date_sent",
            "last_edit_time",
            "edit_history",
            "content",
            "rendered_content",
            "rendered_content_version",
            "recipient_id",
            "recipient__type",
            "recipient__type_id",
            "sender_id",
            "sending_client__name",
            "sender__realm_id",
        ]
        # Uses index: zerver_message_pkey
        messages = Message.objects.filter(id__in=needed_ids).values(*fields)
        MessageDict.sew_submessages_and_reactions_to_msgs(messages)
        return MessageDict.build_dicts_from_raw_db_rows(messages)

    @staticmethod
    def build_dicts_from_raw_db_rows(rows: Iterable[dict[str, Any]]) -> list[dict[str, Any]]:
        native = _build_prepared_raw_message_frames
        if native is not None:
            return cast(
                list[dict[str, Any]],
                native(
                    rows,
                    DB_TOPIC_NAME,
                    Recipient.STREAM,
                    MessageDict.build_message_dict,
                    MessageDict.build_dict_from_raw_db_row,
                ),
            )
        return [MessageDict.build_dict_from_raw_db_row(row) for row in rows]

    @staticmethod
    def build_dict_from_raw_db_row(row: dict[str, Any]) -> dict[str, Any]:
        """
        row is a row from a .values() call, and it needs to have
        all the relevant fields populated
        """

        def get_message_topic(row: dict[str, Any]) -> str:
            if row["recipient__type"] == Recipient.STREAM:
                return row[DB_TOPIC_NAME]
            return ""

        return MessageDict.build_message_dict(
            message_id=row["id"],
            last_edit_time=row["last_edit_time"],
            edit_history_json=row["edit_history"],
            content=row["content"],
            topic_name=get_message_topic(row),
            date_sent=row["date_sent"],
            rendered_content=row["rendered_content"],
            rendered_content_version=row["rendered_content_version"],
            sender_id=row["sender_id"],
            sender_realm_id=row["sender__realm_id"],
            sending_client_name=row["sending_client__name"],
            rendering_realm_id=row.get("rendering_realm_id", row["sender__realm_id"]),
            recipient_id=row["recipient_id"],
            recipient_type=row["recipient__type"],
            recipient_type_id=row["recipient__type_id"],
            reactions=row["reactions"],
            submessages=row["submessages"],
        )

    @staticmethod
    def build_message_dict(
        message_id: int,
        last_edit_time: datetime | None,
        edit_history_json: str | None,
        content: str,
        topic_name: str,
        date_sent: datetime,
        rendered_content: str | None,
        rendered_content_version: int | None,
        sender_id: int,
        sender_realm_id: int,
        sending_client_name: str,
        rendering_realm_id: int,
        recipient_id: int,
        recipient_type: int,
        recipient_type_id: int,
        reactions: list[RawReactionRow],
        submessages: list[dict[str, Any]],
    ) -> dict[str, Any]:
        timestamp = datetime_to_timestamp(date_sent)
        topic_name_key = TOPIC_NAME

        # Render topic_links with the stream's realm instead of the
        # sender's realm; this is important for messages sent by
        # cross-realm bots like NOTIFICATION_BOT.
        rendered_topic_links = topic_links(rendering_realm_id, topic_name)
        topic_links_key = TOPIC_LINKS

        edit = None
        if last_edit_time is not None:
            last_edit_timestamp = datetime_to_timestamp(last_edit_time)
            assert edit_history_json is not None
            edit_history: list[EditHistoryEvent] = orjson.loads(edit_history_json)
            edit = (last_edit_timestamp, edit_history)

        if (
            rendered_content is None
            or rendered_content_version is None
            or rendered_content_version < markdown_version
        ):
            # We really shouldn't be rendering objects in this method, but there is
            # a scenario where we upgrade the version of Markdown and fail to run
            # management commands to re-render historical messages, and then we
            # need to have side effects.  This method is optimized to not need full
            # blown ORM objects, but the Markdown renderer is unfortunately highly
            # coupled to Message, and we also need to persist the new rendered content.
            # If we don't have a message object passed in, we get one here.  The cost
            # of going to the DB here should be overshadowed by the cost of rendering
            # and updating the row.
            # TODO: see #1379 to eliminate Markdown dependencies
            message = Message.objects.select_related("sender").get(id=message_id)

            # It's unfortunate that we need to have side effects on the message
            # in some cases.
            rendered_content = save_message_rendered_content(message, content)

        if (
            native_message_payload.has_cached_frame_assembler()
            and type(topic_name_key) is str
            and topic_name_key == "subject"
            and type(topic_links_key) is str
            and topic_links_key == "topic_links"
            and Message.is_status_message is _REFERENCE_STATUS_MESSAGE
            and ReactionDict.build_dict_from_raw_db_row is _REFERENCE_REACTION_ROW
        ):
            native = native_message_payload.assemble_cached_frame(
                (
                    message_id,
                    sender_id,
                    content,
                    recipient_type_id,
                    recipient_type,
                    recipient_id,
                    timestamp,
                    sending_client_name,
                    topic_name,
                    sender_realm_id,
                    rendered_topic_links,
                ),
                edit,
                rendered_content,
                reactions,
                submessages,
            )
            if native is not None:
                return native

        obj = dict(
            id=message_id,
            sender_id=sender_id,
            content=content,
            recipient_type_id=recipient_type_id,
            recipient_type=recipient_type,
            recipient_id=recipient_id,
            timestamp=timestamp,
            client=sending_client_name,
        )
        obj[topic_name_key] = topic_name
        obj["sender_realm_id"] = sender_realm_id
        obj[topic_links_key] = rendered_topic_links
        if edit is not None:
            obj["last_edit_timestamp"], obj["edit_history"] = edit
        obj["rendered_content"] = rendered_content

        obj["is_me_message"] = Message.is_status_message(content, rendered_content)

        obj["reactions"] = [
            ReactionDict.build_dict_from_raw_db_row(reaction) for reaction in reactions
        ]
        obj["submessages"] = submessages
        return obj

    @staticmethod
    def bulk_hydrate_sender_info(objs: list[dict[str, Any]]) -> None:
        native = _hydrate_prepared_message_sender_batch
        if (
            native is not None
            and _hydrate_prepared_message_senders is not None
            and native(objs, _get_selected_sender_rows, _hydrate_selected_message_senders)
        ):
            return

        sender_ids = list({obj["sender_id"] for obj in objs})
        if not sender_ids:
            return
        sender_dict = {row["id"]: row for row in _get_selected_sender_rows(sender_ids)}
        _hydrate_selected_message_senders(objs, sender_dict)

    @staticmethod
    def hydrate_recipient_info(obj: dict[str, Any], display_recipient: DisplayRecipientT) -> None:
        """
        This method hyrdrates recipient info with things
        like full names and emails of senders.  Eventually
        our clients should be able to hyrdrate these fields
        themselves with info they already have on users.
        """

        native = _hydrate_prepared_message_recipient
        if native is not None and native(
            obj, display_recipient, Recipient.STREAM, Recipient.DIRECT_MESSAGE_GROUP
        ):
            return

        recipient_type = obj["recipient_type"]
        recipient_type_id = obj["recipient_type_id"]
        sender_is_mirror_dummy = obj["sender_is_mirror_dummy"]
        sender_email = obj["sender_email"]
        sender_full_name = obj["sender_full_name"]
        sender_id = obj["sender_id"]

        if recipient_type == Recipient.STREAM:
            display_type = "stream"
        elif recipient_type == Recipient.DIRECT_MESSAGE_GROUP:
            assert not isinstance(display_recipient, str)
            display_type = "private"
            if len(display_recipient) == 1:
                # add the sender in if this isn't a message between
                # someone and themself, preserving ordering
                recip: UserDisplayRecipient = {
                    "email": sender_email,
                    "full_name": sender_full_name,
                    "id": sender_id,
                    "is_mirror_dummy": sender_is_mirror_dummy,
                }
                if recip["email"] < display_recipient[0]["email"]:
                    display_recipient = [recip, display_recipient[0]]
                elif recip["email"] > display_recipient[0]["email"]:
                    display_recipient = [display_recipient[0], recip]
        else:
            raise AssertionError(f"Invalid recipient type {recipient_type}")

        obj["display_recipient"] = display_recipient
        obj["type"] = display_type
        if obj["type"] == "stream":
            obj["stream_id"] = recipient_type_id

    @staticmethod
    def bulk_hydrate_recipient_info(
        objs: list[dict[str, Any]],
        recipient_dm_user_ids: Mapping[int, set[int]] = {},
    ) -> None:
        native = _hydrate_prepared_message_recipient_batch
        if (
            native is not None
            and _hydrate_prepared_message_recipient is not None
            and MessageDict.hydrate_recipient_info is _REFERENCE_HYDRATE_RECIPIENT_INFO
            and native(
                objs,
                recipient_dm_user_ids,
                bulk_fetch_display_recipients,
                MessageDict.hydrate_recipient_info,
                Recipient.STREAM,
                Recipient.DIRECT_MESSAGE_GROUP,
            )
        ):
            return

        recipient_tuples = {  # We use set to eliminate duplicate tuples.
            (
                obj["recipient_id"],
                obj["recipient_type"],
                obj["recipient_type_id"],
            )
            for obj in objs
        }
        display_recipients = bulk_fetch_display_recipients(recipient_tuples, recipient_dm_user_ids)

        for obj in objs:
            MessageDict.hydrate_recipient_info(obj, display_recipients[obj["recipient_id"]])

    @staticmethod
    def set_sender_avatar(
        obj: dict[str, Any], client_gravatar: bool, can_access_sender: bool = True
    ) -> None:
        if not can_access_sender:
            obj["avatar_url"] = get_avatar_for_inaccessible_user()
            return

        sender_id = obj["sender_id"]
        sender_realm_id = obj["sender_realm_id"]
        sender_delivery_email = obj["sender_delivery_email"]
        sender_avatar_source = obj["sender_avatar_source"]
        sender_avatar_version = obj["sender_avatar_version"]

        obj["avatar_url"] = get_avatar_field(
            user_id=sender_id,
            realm_id=sender_realm_id,
            email=sender_delivery_email,
            avatar_source=sender_avatar_source,
            avatar_version=sender_avatar_version,
            medium=False,
            client_gravatar=client_gravatar,
        )


_REFERENCE_HYDRATE_RECIPIENT_INFO = MessageDict.hydrate_recipient_info
