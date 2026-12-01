import os
from collections.abc import Iterable
from functools import lru_cache
from importlib import import_module
from typing import Protocol, TypeAlias, cast

import ahocorasick
from django.db import connection, transaction
from django.db.models.functions import Lower

from zerver.lib.cache import (
    cache_with_key,
    realm_alert_words_automaton_cache_key,
    realm_alert_words_cache_key,
)
from zerver.lib.native_backend import load_native_contract
from zerver.models import AlertWord, Realm, UserProfile
from zerver.models.alert_words import flush_realm_alert_words

_rust_alert_words = (
    import_module("_zulip_backend") if os.environ.get("ZULIP_RUST_ALERT_WORDS") == "1" else None
)
_rust_markdown_alerts = (
    import_module("_zulip_backend")
    if os.environ.get("ZULIP_RUST_MARKDOWN_ALERT_WORDS") == "1"
    else None
)


_rust_prepared_alert_word_additions = load_native_contract(
    "ZULIP_RUST_PREPARED_ALERT_WORD_ADDITIONS", "PREPARED_ALERT_WORD_ADDITIONS_API"
)


_rust_prepared_alert_word_removals = load_native_contract(
    "ZULIP_RUST_PREPARED_ALERT_WORD_REMOVALS", "PREPARED_ALERT_WORD_REMOVALS_API"
)
_prepare_alert_word_removal_keys = getattr(
    _rust_prepared_alert_word_removals, "prepare_alert_word_removal_keys", None
)


_realm_alert_words_projection = load_native_contract(
    "ZULIP_RUST_PROJECTED_REALM_ALERT_WORDS", "PROJECTED_REALM_ALERT_WORDS_API"
)
_group_projected_realm_alert_words = getattr(
    _realm_alert_words_projection, "group_projected_realm_alert_words", None
)


class RustAlertWordMatcher(Protocol):
    def match_user_ids(self, content: bytes) -> set[int]: ...


AlertWordAutomaton: TypeAlias = ahocorasick.Automaton | RustAlertWordMatcher


@cache_with_key(lambda realm: realm_alert_words_cache_key(realm.id), timeout=3600 * 24)
def alert_words_in_realm(realm: Realm) -> dict[int, list[str]]:
    user_ids_and_words = AlertWord.objects.filter(
        realm=realm, user_profile__is_active=True
    ).values_list("user_profile_id", "word")
    group = _group_projected_realm_alert_words
    if callable(group):
        return cast("dict[int, list[str]]", group(user_ids_and_words))
    user_ids_with_words: dict[int, list[str]] = {}
    for user_id, word in user_ids_and_words:
        user_ids_with_words.setdefault(user_id, []).append(word)
    return user_ids_with_words


@cache_with_key(lambda realm: realm_alert_words_automaton_cache_key(realm.id), timeout=3600 * 24)
def get_alert_word_automaton(realm: Realm) -> ahocorasick.Automaton:
    user_id_with_words = alert_words_in_realm(realm)
    alert_word_automaton = ahocorasick.Automaton()
    for user_id, alert_words in user_id_with_words.items():
        for alert_word in alert_words:
            alert_word_lower = alert_word.lower()
            if alert_word_automaton.exists(alert_word_lower):
                (_key, user_ids_for_alert_word) = alert_word_automaton.get(alert_word_lower)
                user_ids_for_alert_word.add(user_id)
            else:
                alert_word_automaton.add_word(alert_word_lower, (alert_word_lower, {user_id}))
    alert_word_automaton.make_automaton()
    # If the kind is not AHOCORASICK after calling make_automaton, it means there is no key present
    # and hence we cannot call items on the automaton yet. To avoid it we return None for such cases
    # where there is no alert-words in the realm.
    # https://pyahocorasick.readthedocs.io/en/latest/#make-automaton
    if alert_word_automaton.kind != ahocorasick.AHOCORASICK:
        return None
    return alert_word_automaton


@lru_cache(maxsize=32)
def _compile_rust_alert_word_matcher(
    snapshot: tuple[tuple[int, tuple[str, ...]], ...],
) -> RustAlertWordMatcher:
    assert _rust_markdown_alerts is not None
    return _rust_markdown_alerts.MarkdownAlertMatcher(
        [(user_id, [word.lower().encode() for word in words]) for user_id, words in snapshot]
    )


def get_alert_word_matcher(realm: Realm) -> AlertWordAutomaton | None:
    if _rust_markdown_alerts is None:
        return get_alert_word_automaton(realm)
    words = alert_words_in_realm(realm)
    if not words:
        return None
    # The shared cache still holds the alert words themselves. Keying by
    # their contents lets a local matcher follow the same invalidations.
    return _compile_rust_alert_word_matcher(
        tuple((user_id, tuple(alert_words)) for user_id, alert_words in words.items())
    )


def user_alert_words(user_profile: UserProfile) -> list[str]:
    return list(AlertWord.objects.filter(user_profile=user_profile).values_list("word", flat=True))


def _select_alert_word_additions(
    existing_words: list[str], new_words: Iterable[str]
) -> Iterable[str]:
    if _rust_alert_words is not None:
        return _rust_alert_words.select_new_alert_words(existing_words, new_words)

    native = getattr(
        _rust_prepared_alert_word_additions, "select_prepared_alert_word_additions", None
    )
    if native is not None and type(new_words) in (list, tuple):
        selected = native(existing_words, new_words)
        if selected is not None:
            return selected

    existing_words_lower = {word.lower() for word in existing_words}
    # Keep the original casing when adding distinct words.
    word_dict: dict[str, str] = {}
    for word in new_words:
        if word.lower() in existing_words_lower:
            continue
        word_dict[word.lower()] = word
    return word_dict.values()


@transaction.atomic(savepoint=False)
def add_user_alert_words(user_profile: UserProfile, new_words: Iterable[str]) -> list[str]:
    existing_words = user_alert_words(user_profile)
    words_to_add = _select_alert_word_additions(existing_words, new_words)
    AlertWord.objects.bulk_create(
        AlertWord(user_profile=user_profile, word=word, realm=user_profile.realm)
        for word in words_to_add
    )
    # Django bulk_create operations don't flush caches, so we need to do this ourselves.
    flush_realm_alert_words(user_profile.realm_id)

    return user_alert_words(user_profile)


def _alert_word_removal_keys(delete_words: Iterable[str]) -> list[str]:
    if callable(_prepare_alert_word_removal_keys) and type(delete_words) in (list, tuple):
        result = _prepare_alert_word_removal_keys(delete_words)
        if result is not None:
            return cast("list[str]", result)
    return [word.lower() for word in delete_words]


@transaction.atomic(savepoint=False)
def remove_user_alert_words(user_profile: UserProfile, delete_words: Iterable[str]) -> list[str]:
    delete_words_lower = _alert_word_removal_keys(delete_words)
    if _rust_alert_words is None:
        AlertWord.objects.annotate(word_lower=Lower("word")).filter(
            user_profile=user_profile,
            word_lower__in=delete_words_lower,
        ).delete()
    elif delete_words_lower:
        with connection.cursor() as cursor:
            _rust_alert_words.delete_alert_words(cursor, user_profile.id, delete_words_lower)

    # The SQL delete relies on the explicit realm flush in place of model signals.
    flush_realm_alert_words(user_profile.realm_id)
    return user_alert_words(user_profile)
