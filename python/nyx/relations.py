from __future__ import annotations

from collections.abc import Iterable, Sequence
from dataclasses import dataclass
from typing import Literal, cast, override

from nyx.columns import RelationField
from nyx.errors import QueryError

__all__ = ("FieldNames", "Include", "Relation", "belongs_to", "field_names", "has_many", "has_one", "related")

type FieldNames = str | Sequence[str]


def field_names(names: FieldNames) -> tuple[str, ...]:
    return (names,) if isinstance(names, str) else tuple(names)


@dataclass(frozen=True, slots=True)
class Relation:
    kind: Literal["has_many", "has_one", "belongs_to"]
    by: tuple[str, ...]
    references: tuple[str, ...]


# These return a Relation, typed as the field it is assigned to.
def has_many[T](by: FieldNames, *, references: FieldNames = ()) -> list[T]:
    """Records of another model whose ``by`` fields hold this record's key: ``list[Warning]``."""
    return cast("list[T]", cast("object", Relation("has_many", field_names(by), field_names(references))))


def has_one[T](by: FieldNames, *, references: FieldNames = ()) -> T | None:
    """Like :func:`has_many`, for at most one record: ``Settings | None``."""
    return cast("T | None", cast("object", Relation("has_one", field_names(by), field_names(references))))


def belongs_to[T](by: FieldNames, *, references: FieldNames = ()) -> T | None:
    """The record of another model whose key this record's ``by`` fields hold: ``Guild | None``."""
    return cast("T | None", cast("object", Relation("belongs_to", field_names(by), field_names(references))))


@dataclass(frozen=True, slots=True)
class Include:
    field: RelationField
    conditions: tuple[object, ...] = ()
    order_by: tuple[object, ...] = ()
    limit: int | None = None
    offset: int = 0
    include: tuple[object, ...] = ()

    @override
    def __repr__(self) -> str:
        return f"related({self.field!r})"


def related(
    field: object,
    *conditions: object,
    order_by: object | tuple[object, ...] = (),
    limit: int | None = None,
    offset: int = 0,
    include: Iterable[object] = (),
) -> Include:
    """A relation to include, narrowed down. ``limit`` and ``offset`` count per record.

    ::

        related(Member.warnings, Warning.is_active == True, order_by=desc(Warning.id), limit=5)
    """
    if not isinstance(field, RelationField):
        raise QueryError(f"related() takes a relation such as Member.warnings, got {field!r}")

    return Include(
        field,
        conditions=conditions,
        order_by=cast("tuple[object, ...]", order_by) if isinstance(order_by, tuple) else (order_by,),
        limit=limit,
        offset=offset,
        include=tuple(include),
    )
