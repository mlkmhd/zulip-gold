"""Formatting of search hits after Django has selected them."""

from collections.abc import Iterable
from typing import Any, TypeAlias, cast

from zerver.lib.native_backend import load_native_contract

SearchHighlightRow: TypeAlias = tuple[
    int, str, str, Iterable[tuple[int, int]], Iterable[tuple[int, int]]
]

_backend = load_native_contract("ZULIP_RUST_SEARCH_HIGHLIGHTS", "SEARCH_HIGHLIGHTS_API")

_selected_backend = load_native_contract(
    "ZULIP_RUST_SELECTED_SEARCH_HIGHLIGHTS", "SELECTED_SEARCH_HIGHLIGHTS_API"
)
_assemble_selected = getattr(_selected_backend, "assemble_selected_search_highlights", None)


_assemble_unhighlighted = getattr(_selected_backend, "assemble_unhighlighted_narrow_matches", None)


_legacy_backend = load_native_contract(
    "ZULIP_RUST_PREPARED_LEGACY_NARROW_MATCHES", "PREPARED_LEGACY_NARROW_MATCHES_API"
)
_assemble_legacy = getattr(_legacy_backend, "assemble_legacy_narrow_matches", None)


def assemble_legacy(
    rows: list[tuple[int, str, str | None]], legacy: dict[int, tuple[str, str]]
) -> dict[int, dict[str, str]] | None:
    if not available() or _assemble_legacy is None:
        return None
    return cast("dict[int, dict[str, str]] | None", _assemble_legacy(rows, legacy))


def assemble_unhighlighted(
    rows: list[tuple[int, str, str]],
) -> dict[int, dict[str, str]] | None:
    if not available() or _assemble_unhighlighted is None:
        return None
    return cast("dict[int, dict[str, str]] | None", _assemble_unhighlighted(rows))


def assemble_selected(rows: list[tuple[Any, ...]]) -> dict[int, dict[str, str]] | None:
    # Preserve the existing switch for all highlight acceleration.
    if not available() or _assemble_selected is None:
        return None
    return cast("dict[int, dict[str, str]] | None", _assemble_selected(rows))


def available() -> bool:
    return callable(getattr(_backend, "assemble_search_highlights", None))


def assemble(rows: list[SearchHighlightRow]) -> dict[int, dict[str, str]] | None:
    native = getattr(_backend, "assemble_search_highlights", None)
    if not callable(native):
        return None
    return cast("dict[int, dict[str, str]] | None", native(rows))
