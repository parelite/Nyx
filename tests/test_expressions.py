"""The filters and updates that field expressions turn into, checked without a backend."""

from __future__ import annotations

import pytest

from nyx import (
    Model,
    PrimaryKey,
    QueryError,
    contains,
    desc,
    ends_with,
    equals,
    has_many,
    is_in,
    is_none,
    not_,
    related,
    starts_with,
)
from nyx.columns import Change, Column, Condition, Descending, as_column
from nyx.query import encode_conditions


class Account(Model, table="fields_accounts"):
    id: PrimaryKey[int]
    name: str = ""
    nick: str | None = None
    xp: int = 0
    notes: list[Entry] = has_many("account_id")


class Entry(Model, table="fields_entries"):
    id: PrimaryKey[int]
    account_id: int
    text: str = ""


# Type checkers read field expressions as plain bools and ints (see nyx.columns), so
# these helpers take ``object`` and recover the runtime type.
def as_condition(value: object) -> Condition:
    assert isinstance(value, Condition)
    return value


def where(value: object) -> dict[str, object]:
    return as_condition(value).where


def as_change(value: object) -> Change:
    assert isinstance(value, Change)
    return value


def test_comparisons_become_operator_filters() -> None:
    assert where(Account.xp == 5) == {"xp": {"equals": 5}}
    assert where(Account.xp != 5) == {"xp": {"not": 5}}
    assert where(Account.xp < 5) == {"xp": {"lt": 5}}
    assert where(Account.xp <= 5) == {"xp": {"lte": 5}}
    assert where(Account.xp > 5) == {"xp": {"gt": 5}}
    assert where(Account.xp >= 5) == {"xp": {"gte": 5}}


def test_conditions_combine_and_negate() -> None:
    both = where((Account.xp > 1) & (Account.name == "a"))
    assert both == {"AND": [{"xp": {"gt": 1}}, {"name": {"equals": "a"}}]}
    either = where((Account.xp > 1) | (Account.name == "a"))
    assert either == {"OR": [{"xp": {"gt": 1}}, {"name": {"equals": "a"}}]}
    assert where(~as_condition(Account.xp > 1)) == {"NOT": {"xp": {"gt": 1}}}
    assert where(not_(Account.xp > 1)) == {"NOT": {"xp": {"gt": 1}}}
    assert repr(Account.xp > 1) == "Condition({'xp': {'gt': 1}})"


def test_text_helpers_choose_case_sensitivity() -> None:
    assert where(contains(Account.name, "ab")) == {"name": {"contains": "ab"}}
    assert where(contains(Account.name, "ab", ignore_case=True)) == {"name": {"contains": "ab", "mode": "insensitive"}}
    assert where(starts_with(Account.name, "a")) == {"name": {"starts_with": "a"}}
    assert where(ends_with(Account.name, "z", ignore_case=True)) == {"name": {"ends_with": "z", "mode": "insensitive"}}
    assert where(equals(Account.name, "Ann", ignore_case=True)) == {"name": {"equals": "Ann", "mode": "insensitive"}}
    assert where(equals(Account.name, "Ann", ignore_case=False)) == {"name": {"equals": "Ann"}}


def test_membership_and_null_checks() -> None:
    assert where(is_in(Account.xp, (1, 2))) == {"xp": {"in": [1, 2]}}
    assert where(is_none(Account.nick)) == {"nick": None}


def test_arithmetic_becomes_atomic_changes() -> None:
    cases: list[tuple[object, str, float]] = [
        (Account.xp + 5, "increment", 5),
        (5 + Account.xp, "increment", 5),
        (Account.xp - 2, "decrement", 2),
        (Account.xp * 3, "multiply", 3),
        (3 * Account.xp, "multiply", 3),
        (Account.xp / 2, "divide", 2),
        (Account.xp // 2, "divide", 2),
    ]
    for change, operator, operand in cases:
        assert as_change(change).encode("xp") == {operator: operand}


def test_changes_need_a_number_and_their_own_field() -> None:
    xp = as_column(Account.xp)
    with pytest.raises(QueryError, match="by a number"):
        _ = Change(xp, "increment", "5")
    with pytest.raises(QueryError, match="by a number"):
        _ = Change(xp, "increment", operand=True)
    with pytest.raises(QueryError, match="same field"):
        _ = as_change(Account.xp + 1).encode("name")


def test_fields_cannot_be_compared_with_each_other() -> None:
    xp = as_column(Account.xp)
    with pytest.raises(QueryError, match="another field"):
        _ = xp == as_column(Account.name)
    with pytest.raises(QueryError, match="another field"):
        _ = xp < as_column(Account.name)


def test_columns_identify_their_model_and_field() -> None:
    xp = as_column(Account.xp)
    assert isinstance(xp, Column)
    assert repr(xp) == "Account.xp"
    assert hash(xp) == hash(Column(Account, "xp"))
    descending = desc(Account.xp)
    assert isinstance(descending, Descending)
    assert descending.column.name == "xp"


def test_helpers_reject_instance_values() -> None:
    with pytest.raises(QueryError, match="on the class"):
        _ = desc(5)
    with pytest.raises(QueryError, match="not on an instance"):
        _ = (Account.xp > 1) & True


def test_conditions_on_another_model_are_rejected() -> None:
    assert encode_conditions(Account, [Account.xp > 1]) == {"xp": {"gt": 1}}
    with pytest.raises(QueryError, match="query got a condition on Entry"):
        _ = encode_conditions(Account, [Entry.text == "x"])


def test_related_narrows_an_include() -> None:
    include = related(Account.notes, Entry.text == "x", order_by=desc(Entry.id), limit=3)
    assert repr(include) == "related(Account.notes)"
    assert include.limit == 3
    assert len(include.order_by) == 1
    assert len(include.conditions) == 1
    with pytest.raises(QueryError, match="takes a relation"):
        _ = related(Account.xp)
