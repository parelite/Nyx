"""What a model's fields are on the class: ``Member.xp`` is a column, ``Member.guild`` a relation.

Type checkers read them as plain values, so ``Member.xp >= 10`` is a ``bool`` to them and a
``Condition`` at runtime. That is why the public helpers are typed on plain values too.
"""

from __future__ import annotations

from typing import cast, final, override

from nyx.errors import QueryError

__all__ = ("Change", "Column", "Condition", "Descending", "RelationField", "as_column", "as_condition", "desc")


@final
class Condition:
    __slots__: tuple[str, ...] = ("models", "where")

    where: dict[str, object]
    models: frozenset[type]

    def __init__(self, where: dict[str, object], models: frozenset[type]) -> None:
        self.where = where
        self.models = models

    def __and__(self, other: object) -> Condition:
        other = as_condition(other)
        return Condition({"AND": [self.where, other.where]}, self.models | other.models)

    def __or__(self, other: object) -> Condition:
        other = as_condition(other)
        return Condition({"OR": [self.where, other.where]}, self.models | other.models)

    def __invert__(self) -> Condition:
        return Condition({"NOT": self.where}, self.models)

    def __bool__(self) -> bool:
        raise TypeError("a condition has no truth value: combine conditions with & and |, not `and` and `or`")

    @override
    def __repr__(self) -> str:
        return f"Condition({self.where!r})"


@final
class Change:
    """``Member.xp + 5``: arithmetic the database applies, without reading the value first."""

    __slots__: tuple[str, ...] = ("column", "operand", "operator")

    column: Column
    operator: str
    operand: int | float

    def __init__(self, column: Column, operator: str, operand: object) -> None:
        if isinstance(operand, bool) or not isinstance(operand, int | float):
            raise QueryError(f"{column!r} can only be changed by a number, got {operand!r}")

        self.column = column
        self.operator = operator
        self.operand = operand

    def encode(self, field: str) -> dict[str, object]:
        if field != self.column.name:
            raise QueryError(f"{field}= is set from {self.column!r}; arithmetic must use the same field")

        return {self.operator: self.operand}


@final
class Column:
    __slots__: tuple[str, ...] = ("model", "name")

    model: type
    name: str

    def __init__(self, model: type, name: str) -> None:
        self.model = model
        self.name = name

    @override
    def __repr__(self) -> str:
        return f"{self.model.__name__}.{self.name}"

    @override
    def __hash__(self) -> int:
        return hash((self.model, self.name))

    def condition(self, where: object) -> Condition:
        return Condition({self.name: where}, frozenset({self.model}))

    def _compare(self, operator: str, operand: object) -> Condition:
        if isinstance(operand, Column):
            raise QueryError(f"{self!r} cannot be compared with another field ({operand!r}); compare it with a value")

        return self.condition({operator: operand})

    # Comparisons return conditions, not bools: the point of a column. Hence the ignores.
    @override
    def __eq__(self, other: object) -> Condition:  # pyright: ignore[reportIncompatibleMethodOverride]
        return self._compare("equals", other)

    @override
    def __ne__(self, other: object) -> Condition:  # pyright: ignore[reportIncompatibleMethodOverride]
        return self._compare("not", other)

    def __lt__(self, other: object) -> Condition:
        return self._compare("lt", other)

    def __le__(self, other: object) -> Condition:
        return self._compare("lte", other)

    def __gt__(self, other: object) -> Condition:
        return self._compare("gt", other)

    def __ge__(self, other: object) -> Condition:
        return self._compare("gte", other)

    # Named as on str, which is what a type checker takes a text column for.
    def startswith(self, prefix: str) -> Condition:
        return self.condition({"starts_with": prefix})

    def endswith(self, suffix: str) -> Condition:
        return self.condition({"ends_with": suffix})

    def __add__(self, operand: object) -> Change:
        return Change(self, "increment", operand)

    def __radd__(self, operand: object) -> Change:
        return Change(self, "increment", operand)

    def __sub__(self, operand: object) -> Change:
        return Change(self, "decrement", operand)

    def __mul__(self, operand: object) -> Change:
        return Change(self, "multiply", operand)

    def __rmul__(self, operand: object) -> Change:
        return Change(self, "multiply", operand)

    def __truediv__(self, operand: object) -> Change:
        return Change(self, "divide", operand)

    def __floordiv__(self, operand: object) -> Change:
        return Change(self, "divide", operand)


@final
class Descending:
    __slots__: tuple[str, ...] = ("column",)

    column: Column

    def __init__(self, column: Column) -> None:
        self.column = column


@final
class RelationField:
    __slots__: tuple[str, ...] = ("model", "name")

    model: type
    name: str

    def __init__(self, model: type, name: str) -> None:
        self.model = model
        self.name = name

    @override
    def __repr__(self) -> str:
        return f"{self.model.__name__}.{self.name}"


def as_column(field: object) -> Column:
    if isinstance(field, Column):
        return field

    raise QueryError(f"expected a model field such as Guild.xp (on the class, not an instance), got {field!r}")


def as_condition(expression: object) -> Condition:
    if isinstance(expression, Condition):
        return expression

    raise QueryError(
        f"expected a condition such as Guild.xp >= 10 (on the class, not on an instance), got {expression!r}"
    )


def desc[T](field: T) -> T:
    """Sorts by ``field`` from largest to smallest: ``order_by(desc(Member.xp))``."""
    return cast("T", Descending(as_column(field)))
