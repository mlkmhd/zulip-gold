# See the Zulip URL spec at https://zulip.com/api/zulip-urls

import urllib.parse
from typing import Any, cast
from urllib.parse import urlsplit

import re2

from zerver.lib.native_backend import load_native_contract
from zerver.lib.topic import get_topic_from_message_info
from zerver.lib.types import UserDisplayRecipient
from zerver.models import Realm, Stream, UserProfile

_rust_url_fragments = load_native_contract("ZULIP_RUST_URL_FRAGMENTS", "URL_FRAGMENTS_API")
_rust_message_link_router = load_native_contract(
    "ZULIP_RUST_PREPARED_MESSAGE_LINK_ROUTER", "PREPARED_MESSAGE_LINK_ROUTER_API"
)
_route_prepared_message_link = getattr(
    _rust_message_link_router, "route_prepared_message_link", None
)
_build_prepared_pm_message_url = getattr(_rust_url_fragments, "build_prepared_pm_message_url", None)
_build_prepared_channel_topic_url = getattr(
    _rust_url_fragments, "build_prepared_channel_topic_url", None
)

_rust_channel_narrow_slug = load_native_contract(
    "ZULIP_RUST_CHANNEL_NARROW_SLUG", "CHANNEL_NARROW_SLUG_API"
)

_rust_ascii_user_narrow_slug = load_native_contract(
    "ZULIP_RUST_ASCII_USER_NARROW_SLUG", "ASCII_USER_NARROW_SLUG_API"
)

_rust_named_stream_message_url = load_native_contract(
    "ZULIP_RUST_PREPARED_NAMED_STREAM_MESSAGE_URL", "PREPARED_NAMED_STREAM_MESSAGE_URL_API"
)
_build_prepared_named_stream_message_url = getattr(
    _rust_named_stream_message_url, "build_prepared_named_stream_message_url", None
)

_rust_personal_narrow_url = load_native_contract(
    "ZULIP_RUST_PREPARED_PERSONAL_NARROW_URL", "PREPARED_PERSONAL_NARROW_URL_API"
)
_build_prepared_personal_narrow_url = getattr(
    _rust_personal_narrow_url, "build_prepared_personal_narrow_url", None
)

_rust_group_narrow_url = load_native_contract(
    "ZULIP_RUST_PREPARED_GROUP_NARROW_URL", "PREPARED_GROUP_NARROW_URL_API"
)
_build_prepared_group_narrow_url = getattr(
    _rust_group_narrow_url, "build_prepared_group_narrow_url", None
)

_rust_small_dm_narrow_url = load_native_contract(
    "ZULIP_RUST_PREPARED_SMALL_DM_NARROW_URL", "PREPARED_SMALL_DM_NARROW_URL_API"
)
_build_prepared_small_dm_narrow_url = getattr(
    _rust_small_dm_narrow_url, "build_prepared_small_dm_narrow_url", None
)

hash_replacements = {
    "%": ".",
    "(": ".28",
    ")": ".29",
    ".": ".2E",
}


def encode_hash_component(s: str) -> str:
    if _rust_url_fragments is not None and type(s) is str:
        rust_encoded = _rust_url_fragments.encode_narrow_hash_component(s)
        if rust_encoded is not None:
            return rust_encoded
    encoded = urllib.parse.quote(s, safe="")
    return "".join(hash_replacements.get(c, c) for c in encoded)


def encode_channel(channel_id: int, channel_name: str, with_operator: bool = False) -> str:
    """
    This encodes the given `channel_id` and `channel_name`
    into a recipient slug string that can be used to
    construct a narrow URL.

    e.g., 9, "Verona" -> "99-Verona"

    The `with_operator` parameter decides whether to append
    the "channel" operator to the recipient slug or not.

    e.g., "channel/99-Verona"
    """
    native = getattr(_rust_channel_narrow_slug, "encode_narrow_channel", None)
    if callable(native) and type(with_operator) is bool:
        encoded = cast("str | None", native(channel_id, channel_name, with_operator))
        if encoded is not None:
            return encoded

    channel_name = channel_name.replace(" ", "-")
    encoded_channel = str(channel_id) + "-" + encode_hash_component(channel_name)
    if with_operator:
        return f"channel/{encoded_channel}"
    return encoded_channel


def encode_user_ids(
    user_ids: list[int],
    with_operator: bool = False,
) -> str:
    """
    This encodes the given `user_ids` into recipient slug
    string that can be used to construct a narrow URL.

    e.g., [13, 23, 9] -> "13,23,9-group"

    The `with_operator` parameter decides whether to append
    the "dm" operator to the recipient slug or not.

    e.g., "dm/13,23,9-group"

    """
    assert len(user_ids) > 0
    if _rust_url_fragments is not None and type(with_operator) is bool:
        rust_encoded = _rust_url_fragments.encode_narrow_user_ids(user_ids, with_operator)
        if rust_encoded is not None:
            return rust_encoded

    # For 3 or more user ids we use the "-group" decoration tag.
    # If we're only working with 1-2 user ids, it's either a
    # one-on-one direct message or direct message to ones self.
    # In this case, we don't include any decoration tag to the
    # slug.
    decoration_tag = ""
    if len(user_ids) >= 3:
        decoration_tag = "-group"

    direct_message_slug = ",".join([str(user_id) for user_id in sorted(user_ids)]) + decoration_tag
    if with_operator:
        return f"dm/{direct_message_slug}"
    return direct_message_slug


def encode_user_full_name_and_id(full_name: str, user_id: int, with_operator: bool = False) -> str:
    """
    This encodes the given `full_name` and `user_id` into a
    recipient slug string that can be used to construct a
    narrow URL.

    e.g., 9, "King Hamlet" -> "9-King-Hamlet"

    The `with_operator` parameter decides whether to append
    the "dm" operator to the recipient slug or not.

    e.g., "dm/9-King-Hamlet"
    """
    native = getattr(_rust_ascii_user_narrow_slug, "encode_narrow_user_slug_ascii", None)
    if callable(native):
        encoded = cast("str | None", native(full_name, user_id, with_operator))
        if encoded is not None:
            return encoded

    encoded_user_name = re2.sub(r'[ "%\/<>`\p{C}]+', "-", full_name.strip())
    direct_message_slug = str(user_id) + "-" + encoded_user_name
    if with_operator:
        return f"dm/{direct_message_slug}"
    return direct_message_slug


def personal_narrow_url(*, realm: Realm, sender_id: int, sender_full_name: str) -> str:
    if _build_prepared_personal_narrow_url is not None:
        return _build_prepared_personal_narrow_url(
            realm,
            sender_id,
            sender_full_name,
            # Resolve the encoder after reading realm.url.
            lambda name, user_id: encode_user_full_name_and_id(name, user_id),  # noqa: PLW0108
        )
    base_url = f"{realm.url}/#narrow/dm/"
    direct_message_slug = encode_user_full_name_and_id(sender_full_name, sender_id)
    return base_url + direct_message_slug


def direct_message_group_narrow_url(
    *, user: UserProfile, display_recipient: list[UserDisplayRecipient]
) -> str:
    realm = user.realm
    if (
        _build_prepared_small_dm_narrow_url is not None
        and type(display_recipient) is list
        and 1 <= len(display_recipient) <= 2
    ):
        return _build_prepared_small_dm_narrow_url(
            realm,
            user,
            display_recipient,
            lambda origin, user_id, name: personal_narrow_url(
                realm=origin, sender_id=user_id, sender_full_name=name
            ),
        )
    if len(display_recipient) == 1:
        # For self-DMs, we use the personal narrow URL format.
        return personal_narrow_url(realm=realm, sender_id=user.id, sender_full_name=user.full_name)
    if len(display_recipient) == 2:
        # For 1:1 DMs, we use the personal narrow URL format.
        other_user = next(r for r in display_recipient if r["id"] != user.id)
        return personal_narrow_url(
            realm=realm, sender_id=other_user["id"], sender_full_name=other_user["full_name"]
        )

    # For group DMs with more than 2 users, we use other user IDs to create a slug.
    if (
        _build_prepared_group_narrow_url is not None
        and type(display_recipient) is list
        and len(display_recipient) >= 3
    ):
        # Resolve the encoder only after reading the existing recipient rows.
        return _build_prepared_group_narrow_url(
            realm,
            user,
            display_recipient,
            lambda ids: encode_user_ids(ids),  # noqa: PLW0108
        )
    other_user_ids = [r["id"] for r in display_recipient if r["id"] != user.id]
    direct_message_slug = encode_user_ids(other_user_ids)

    # `encode_user_ids` adds the decoration tag "-group" if length
    # of the user_ids passed to it is 3 or more. `other_user_ids`
    # has 1 less user ID, so we manually add the tag here.
    if len(other_user_ids) == 2:
        direct_message_slug += "-group"

    base_url = f"{realm.url}/#narrow/dm/"
    return base_url + direct_message_slug


def stream_narrow_url(realm: Realm, stream: Stream) -> str:
    if _build_prepared_channel_topic_url is not None:
        return _build_prepared_channel_topic_url(
            realm, stream, None, encode_channel, encode_hash_component, False
        )
    base_url = f"{realm.url}/#narrow/channel/"
    return base_url + encode_channel(stream.id, stream.name)


def topic_narrow_url(*, realm: Realm, stream: Stream, topic_name: str) -> str:
    if _build_prepared_channel_topic_url is not None:
        return _build_prepared_channel_topic_url(
            realm, stream, topic_name, encode_channel, encode_hash_component, True
        )
    base_url = f"{realm.url}/#narrow/channel/"
    return f"{base_url}{encode_channel(stream.id, stream.name)}/topic/{encode_hash_component(topic_name)}"


def message_link_url(
    realm: Realm | None, message: dict[str, Any], *, conversation_link: bool = False
) -> str:
    """Builds a link to a message. Passing a realm produces an absolute
    URL; passing None produces a link relative to the Zulip server.
    """
    if _route_prepared_message_link is not None:
        return _route_prepared_message_link(
            message,
            lambda: stream_message_url(
                realm=realm, message=message, conversation_link=conversation_link
            ),
            lambda: pm_message_url(
                realm=realm, message=message, conversation_link=conversation_link
            ),
        )
    if message["type"] == "stream":
        url = stream_message_url(
            realm=realm,
            message=message,
            conversation_link=conversation_link,
        )
        return url

    url = pm_message_url(
        realm=realm,
        message=message,
        conversation_link=conversation_link,
    )
    return url


def stream_message_url(
    realm: Realm | None,
    message: dict[str, Any],
    *,
    conversation_link: bool = False,
    include_channel_name: bool = True,
) -> str:
    # This adapter is only for the already selected named-channel path.
    # Keep the ID-only path separate: it must not call the name encoder.
    # The lambdas resolve each encoder after the preceding callback.
    if _build_prepared_named_stream_message_url is not None and include_channel_name is True:
        return _build_prepared_named_stream_message_url(
            realm,
            message,
            conversation_link,
            lambda info: get_topic_from_message_info(info),  # noqa: PLW0108
            lambda topic: encode_hash_component(topic),  # noqa: PLW0108
            lambda channel_id, channel_name: encode_channel(channel_id, channel_name),  # noqa: PLW0108
        )
    if conversation_link:
        with_or_near = "with"
    else:
        with_or_near = "near"
    message_id = str(message["id"])
    stream_id = message["stream_id"]
    stream_name = message["display_recipient"]
    topic_name = get_topic_from_message_info(message)
    encoded_topic_name = encode_hash_component(topic_name)
    if include_channel_name:
        encoded_stream = encode_channel(stream_id, stream_name)
    else:
        # Used when the URL must not reveal the channel name (e.g. for a
        # write-only bot); Zulip still resolves the channel from the ID alone.
        encoded_stream = str(stream_id)

    narrow_fragments = (
        f"#narrow/channel/{encoded_stream}/topic/{encoded_topic_name}/{with_or_near}/{message_id}"
    )
    if realm is None:
        return narrow_fragments
    return f"{realm.url}/{narrow_fragments}"


def pm_message_url(
    realm: Realm | None, message: dict[str, Any], *, conversation_link: bool = False
) -> str:
    if _build_prepared_pm_message_url is not None:
        return _build_prepared_pm_message_url(realm, message, conversation_link, encode_user_ids)

    if conversation_link:
        with_or_near = "with"
    else:
        with_or_near = "near"

    message_id = str(message["id"])
    user_ids = [recipient["id"] for recipient in message["display_recipient"]]

    direct_message_slug = encode_user_ids(user_ids)

    narrow_fragments = f"#narrow/dm/{direct_message_slug}/{with_or_near}/{message_id}"
    if realm is None:
        return narrow_fragments
    return f"{realm.url}/{narrow_fragments}"


def append_url_query_string(original_url: str, query: str) -> str:
    u = urlsplit(original_url)
    query = u.query + ("&" if u.query and query else "") + query
    return u._replace(query=query).geturl()
