import hashlib
import os
import re
from dataclasses import dataclass
from typing import cast

import orjson
from django.conf import settings
from django.contrib.staticfiles.storage import staticfiles_storage
from django.utils.translation import gettext as _

from zerver.lib.exceptions import JsonableError
from zerver.lib.mime_types import guess_extension
from zerver.lib.native_backend import load_native_contract
from zerver.lib.storage import static_path
from zerver.models import Reaction, Realm, RealmEmoji, UserProfile
from zerver.models.realm_emoji import (
    get_all_custom_emoji_for_realm,
    get_name_keyed_dict_for_active_realm_emoji,
)

emoji_codes_path = static_path("generated/emoji/emoji_codes.json")
if not os.path.exists(emoji_codes_path):  # nocoverage
    # During the collectstatic step of build-release-tarball,
    # prod-static/serve/generated/emoji won't exist yet.
    emoji_codes_path = os.path.join(
        os.path.dirname(__file__),
        "../../static/generated/emoji/emoji_codes.json",
    )

with open(emoji_codes_path, "rb") as fp:
    emoji_codes = orjson.loads(fp.read())

name_to_codepoint = emoji_codes["name_to_codepoint"]
codepoint_to_name = emoji_codes["codepoint_to_name"]
EMOTICON_CONVERSIONS = emoji_codes["emoticon_conversions"]

possible_emoticons = EMOTICON_CONVERSIONS.keys()
possible_emoticon_regexes = (re.escape(emoticon) for emoticon in possible_emoticons)
terminal_symbols = r",.;?!()\[\] \"'\n\t"  # from composebox_typeahead.ts
EMOTICON_RE = (
    rf"(?<![^{terminal_symbols}])(?P<emoticon>("
    + r")|(".join(possible_emoticon_regexes)
    + rf"))(?![^{terminal_symbols}])"
)


def data_url() -> str:
    # This bakes a hash into the URL, which looks something like
    # static/webpack-bundles/files/64.0cdafdf0b6596657a9be.png
    # This is how Django deals with serving static files in a cacheable way.
    # See PR #22275 for details.
    return staticfiles_storage.url("generated/emoji/emoji_api.json")


_rust_emoticon_text = load_native_contract(
    "ZULIP_RUST_PREPARED_EMOTICON_TEXT", "PREPARED_EMOTICON_TEXT_API"
)
_reference_emoticon_sub = re.sub
_reference_emoticon_escape = re.escape


# Translates emoticons to their colon syntax, e.g. `:smiley:`.
def translate_emoticons(text: str) -> str:
    native = getattr(_rust_emoticon_text, "translate_prepared_emoticons", None)
    if (
        callable(native)
        and re.sub is _reference_emoticon_sub
        and re.escape is _reference_emoticon_escape
    ):
        value = cast("str | None", native(text, EMOTICON_CONVERSIONS))
        if value is not None:
            return value

    translated = text

    for emoticon in EMOTICON_CONVERSIONS:
        translated = re.sub(re.escape(emoticon), EMOTICON_CONVERSIONS[emoticon], translated)

    return translated


@dataclass
class EmojiData:
    emoji_code: str
    reaction_type: str


_rust_emoji_metadata = load_native_contract(
    "ZULIP_RUST_PREPARED_EMOJI_METADATA", "PREPARED_EMOJI_METADATA_API"
)
_validate_prepared_builtin_emoji = getattr(
    _rust_emoji_metadata, "validate_prepared_builtin_emoji", None
)
_validate_prepared_realm_emoji = getattr(
    _rust_emoji_metadata, "validate_prepared_realm_emoji", None
)


def get_emoji_data(realm_id: int, emoji_name: str) -> EmojiData:
    # Even if emoji_name is either in name_to_codepoint or named "zulip",
    # we still need to call get_realm_active_emoji.
    realm_emoji_dict = get_name_keyed_dict_for_active_realm_emoji(realm_id)
    select = getattr(_rust_emoji_metadata, "select_prepared_emoji_metadata", None)
    if callable(select):
        prepared = cast(
            "tuple[str, int] | None", select(emoji_name, realm_emoji_dict, name_to_codepoint)
        )
        if prepared is not None:
            codepoint, kind = prepared
            reaction_type = (
                Reaction.REALM_EMOJI,
                Reaction.ZULIP_EXTRA_EMOJI,
                Reaction.UNICODE_EMOJI,
            )[kind]
            return EmojiData(emoji_code=codepoint, reaction_type=reaction_type)

    realm_emoji = realm_emoji_dict.get(emoji_name)

    if realm_emoji is not None:
        emoji_code = str(realm_emoji["id"])
        return EmojiData(emoji_code=emoji_code, reaction_type=Reaction.REALM_EMOJI)

    if emoji_name == "zulip":
        return EmojiData(emoji_code=emoji_name, reaction_type=Reaction.ZULIP_EXTRA_EMOJI)

    if emoji_name in name_to_codepoint:
        emoji_code = name_to_codepoint[emoji_name]
        return EmojiData(emoji_code=emoji_code, reaction_type=Reaction.UNICODE_EMOJI)

    raise JsonableError(_("Emoji '{emoji_name}' does not exist").format(emoji_name=emoji_name))


def check_emoji_request(realm: Realm, emoji_name: str, emoji_code: str, emoji_type: str) -> None:
    # For a given realm and emoji type, checks whether an emoji
    # code is valid for new reactions, or not.
    if emoji_type == "realm_emoji":
        # We cache emoji, so this generally avoids a round trip,
        # but it does require deserializing a bigger data structure
        # than we need.
        realm_emojis = get_all_custom_emoji_for_realm(realm.id)
        realm_emoji = realm_emojis.get(emoji_code)
        if (
            _validate_prepared_realm_emoji is not None
            and type(emoji_name) is str
            and (realm_emoji is None or type(realm_emoji) is dict)
        ):
            error = _validate_prepared_realm_emoji(realm_emoji, emoji_name)
            if error is None:
                return
            if error == "Invalid custom emoji.":
                raise JsonableError(_("Invalid custom emoji."))
            if error == "Invalid custom emoji name.":
                raise JsonableError(_("Invalid custom emoji name."))
            if error == "This custom emoji has been deactivated.":
                raise JsonableError(_("This custom emoji has been deactivated."))
        if realm_emoji is None:
            raise JsonableError(_("Invalid custom emoji."))
        if realm_emoji["name"] != emoji_name:
            raise JsonableError(_("Invalid custom emoji name."))
        if realm_emoji["deactivated"]:
            raise JsonableError(_("This custom emoji has been deactivated."))
        return

    if (
        _validate_prepared_builtin_emoji is not None
        and type(emoji_name) is str
        and type(emoji_code) is str
        and type(emoji_type) is str
    ):
        error = _validate_prepared_builtin_emoji(
            emoji_name, emoji_code, emoji_type, codepoint_to_name, name_to_codepoint
        )
        if error is None:
            return
        if error == "Invalid emoji code.":
            raise JsonableError(_("Invalid emoji code."))
        if error == "Invalid emoji name.":
            raise JsonableError(_("Invalid emoji name."))
        if error == "Invalid emoji type.":
            raise JsonableError(_("Invalid emoji type."))

    if emoji_type == "zulip_extra_emoji":
        if emoji_code != "zulip":
            raise JsonableError(_("Invalid emoji code."))
        if emoji_name != emoji_code:
            raise JsonableError(_("Invalid emoji name."))
    elif emoji_type == "unicode_emoji":
        if emoji_code not in codepoint_to_name:
            raise JsonableError(_("Invalid emoji code."))
        if name_to_codepoint.get(emoji_name) != emoji_code:
            raise JsonableError(_("Invalid emoji name."))
    else:
        # The above are the only valid emoji types
        raise JsonableError(_("Invalid emoji type."))


def check_remove_custom_emoji(user_profile: UserProfile, emoji_name: str) -> None:
    # normal users can remove emoji they themselves added
    if user_profile.is_realm_admin:
        return

    emoji = RealmEmoji.objects.filter(
        realm=user_profile.realm, name=emoji_name, deactivated=False
    ).first()
    current_user_is_author = emoji is not None and emoji.author.id == user_profile.id
    if not current_user_is_author:
        raise JsonableError(_("Must be an organization administrator or emoji author"))


_rust_custom_emoji_name = load_native_contract(
    "ZULIP_RUST_PREPARED_CUSTOM_EMOJI_NAME", "PREPARED_CUSTOM_EMOJI_NAME_API"
)
_classify_prepared_custom_emoji_name = getattr(
    _rust_custom_emoji_name, "classify_prepared_custom_emoji_name", None
)
_reference_emoji_name_match = re.match


def check_valid_emoji_name(emoji_name: str) -> None:
    reason = None
    if _classify_prepared_custom_emoji_name is not None and re.match is _reference_emoji_name_match:
        reason = _classify_prepared_custom_emoji_name(emoji_name)
    if reason is None:
        if not emoji_name:
            reason = 1
        elif re.match(r"^[0-9a-z\-_]+(?<![\-_])$", emoji_name):
            reason = 0
        elif re.match(r"^[0-9a-z\-_]+$", emoji_name):
            reason = 2
        else:
            reason = 3

    if reason == 0:
        return
    if reason == 1:
        raise JsonableError(_("Emoji name is missing"))
    if reason == 2:
        raise JsonableError(_("Emoji names must end with either a letter or digit."))
    raise JsonableError(
        _(
            "Emoji names must contain only lowercase English letters, digits, spaces, dashes, and underscores."
        )
    )


def get_emoji_file_name(content_type: str, emoji_id: int) -> str:
    image_ext = guess_extension(content_type, strict=False)
    # The only callsite of this pre-limits the content_type to a
    # reasonable set that we know have extensions.
    assert image_ext is not None

    # We salt this with a server-side secret so that it is not
    # enumerable by clients, and will not collide on the server.  New
    # realm imports may pass a synthetic emoji_id, which is fine as
    # long as it starts at 1, and as such later emoji cannot collide
    # unless there is a legit hash collision.
    #
    # We truncate the hash at 8 characters, as this is enough entropy
    # to make collisions vanishingly unlikely.  In the event of a
    # collusion, the id will advance and a manual retry will succeed.
    hash_key = settings.AVATAR_SALT.encode() + b":" + str(emoji_id).encode()
    return "".join((hashlib.sha256(hash_key).hexdigest()[0:8], image_ext))
