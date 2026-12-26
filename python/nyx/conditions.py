"""Conditions that Python's comparison operators have no way to write."""

from __future__ import annotations

from collections.abc import Iterable
from typing import cast

from nyx.columns import Condition, as_column, as_condition

__all__ = ("contains", "ends_with", "equals", "is_in", "is_none", "not_", "starts_with")


def _as_bool(condition: Condition) -> bool:
    return cast("bool", cast("object", condition))


def _match_text(field: object, operator: str, text: str, *, ignore_case: bool) -> bool:
    mode = {"mode": "insensitive"} if ignore_case else {}

    return _as_bool(as_column(field).condition({operator: text, **mode}))


def contains(field: str | None, text: str, *, ignore_case: bool = False) -> bool:
    return _match_text(field, "contains", text, ignore_case=ignore_case)


def starts_with(field: str | None, text: str, *, ignore_case: bool = False) -> bool:
    return _match_text(field, "starts_with", text, ignore_case=ignore_case)


def ends_with(field: str | None, text: str, *, ignore_case: bool = False) -> bool:
    return _match_text(field, "ends_with", text, ignore_case=ignore_case)


def equals(field: str | None, text: str, *, ignore_case: bool) -> bool:
    """``Guild.name == text`` already covers the case-sensitive form."""
    return _match_text(field, "equals", text, ignore_case=ignore_case)


def is_in[T](field: T, values: Iterable[T]) -> bool:
    return _as_bool(as_column(field).condition({"in": list(values)}))


def is_none(field: object) -> bool:
    return _as_bool(as_column(field).condition(None))


def not_(condition: bool) -> bool:  # noqa: FBT001
    """Like SQL, a ``None`` field matches neither a condition nor its negation."""
    return _as_bool(~as_condition(condition))
