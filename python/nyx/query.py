from __future__ import annotations

from collections.abc import Generator, Iterable
from typing import Protocol, cast, final, override

import msgspec

from nyx.columns import Change, Column, Descending, as_condition
from nyx.errors import QueryError
from nyx.model import Model
from nyx.relations import Include, related
from nyx.schema import relation_target

__all__ = ("Query", "RecordSource", "encode_changes", "encode_conditions")


class RecordSource[M: Model](Protocol):
    """What a query needs from the table it selects from."""

    @property
    def model(self) -> type[M]: ...
    async def run(self, operation: str, **arguments: object) -> bytes: ...
    def decode_all(self, response: bytes) -> list[M]: ...
    def decode_optional(self, response: bytes) -> M | None: ...


def encode_changes(changes: dict[str, object]) -> dict[str, object]:
    return {field: change.encode(field) if isinstance(change, Change) else change for field, change in changes.items()}


def encode_conditions(model: type[Model], expressions: Iterable[object]) -> dict[str, object]:
    filters: list[dict[str, object]] = []

    for expression in expressions:
        condition = as_condition(expression)

        if foreign := next((owner for owner in condition.models if not issubclass(model, owner)), None):
            raise QueryError(f"a {model.__name__} query got a condition on {foreign.__name__}")

        filters.append(condition.where)

    return _all_of(filters)


def _all_of(filters: Iterable[dict[str, object]]) -> dict[str, object]:
    needed = [condition for condition in filters if condition]

    return needed[0] if len(needed) == 1 else {"AND": needed} if needed else {}


def _encode_sort(field: object) -> dict[str, str]:
    if isinstance(field, Descending):
        return {field.column.name: "desc"}

    if isinstance(field, Column):
        return {field.name: "asc"}

    raise QueryError(f"order_by takes fields such as Member.xp or desc(Member.xp), got {field!r}")


def _encode_include(model: type[Model], relation: object) -> dict[str, object]:
    include = relation if isinstance(relation, Include) else related(relation)
    field = include.field

    if not issubclass(model, field.model):
        raise QueryError(f"{field!r} is not a relation of {model.__name__}")

    target = relation_target(model, field.name)

    return {
        "relation": field.name,
        "where": encode_conditions(target, include.conditions),
        "order_by": [_encode_sort(sort) for sort in include.order_by],
        "take": include.limit,
        "skip": include.offset,
        "include": [_encode_include(target, nested) for nested in include.include],
    }


class _Selection(msgspec.Struct, frozen=True):
    where: dict[str, object] = {}
    order_by: list[dict[str, str]] = []
    skip: int = 0
    take: int | None = None
    include: list[dict[str, object]] = []


@final
class Query[M: Model]:
    """A lazy selection of records. Each method returns a new query; awaiting it runs it.

    ::

        top = await db.members.where(Member.guild_id == guild_id).order_by(desc(Member.xp)).limit(10)
    """

    __slots__: tuple[str, ...] = ("_selection", "_source")

    _source: RecordSource[M]
    _selection: _Selection

    def __init__(self, source: RecordSource[M], selection: _Selection | None = None) -> None:
        self._source = source
        self._selection = selection or _Selection()

    def _with(self, **changes: object) -> Query[M]:
        return Query(self._source, msgspec.structs.replace(self._selection, **changes))

    def where(self, *conditions: object, **equals: object) -> Query[M]:
        """Keeps records matching every condition (``Member.xp >= 10``) and every
        ``field=value`` pair. Combine conditions with ``&`` and ``|``."""
        matching = encode_conditions(self._source.model, conditions)
        pairs = [{field: value} for field, value in equals.items()]

        return self._with(where=_all_of([self._selection.where, matching, *pairs]))

    def order_by(self, *fields: object) -> Query[M]:
        """Sorts by these fields, ``desc(Member.xp)`` for largest first. Ties fall back to the
        primary key, so pages never overlap."""
        return self._with(order_by=[_encode_sort(field) for field in fields])

    def limit(self, count: int) -> Query[M]:
        return self._with(take=count)

    def offset(self, count: int) -> Query[M]:
        return self._with(skip=count)

    def include(self, *relations: object) -> Query[M]:
        """Loads relations onto each record: ``include(Member.guild, Member.warnings)``. Each
        relation costs one more query, however many records there are. Use :func:`related`
        to filter, sort, limit or nest one."""
        added = [_encode_include(self._source.model, relation) for relation in relations]

        return self._with(include=[*self._selection.include, *added])

    @override
    def __repr__(self) -> str:
        return f"Query({self._source.model.__name__}, where={self._selection.where!r})"

    def __await__(self) -> Generator[object, None, list[M]]:
        return self.all().__await__()

    async def all(self) -> list[M]:
        return self._source.decode_all(await self._run("find_many"))

    async def first(self) -> M | None:
        return self._source.decode_optional(await self._run("find_first"))

    async def _run(self, operation: str) -> bytes:
        return await self._source.run(operation, **cast("dict[str, object]", msgspec.structs.asdict(self._selection)))

    async def exists(self) -> bool:
        return await self.first() is not None

    async def count(self) -> int:
        return await self._run_on_all("count")

    async def update(self, **changes: object) -> int:
        """Changes every selected record and returns how many. ``xp=Member.xp + 5`` adds in
        the database, so concurrent updates are not lost."""
        return await self._run_on_all("update_many", data=encode_changes(changes))

    async def delete(self) -> int:
        return await self._run_on_all("delete_many")

    async def _run_on_all(self, operation: str, **arguments: object) -> int:
        if self._selection.skip or self._selection.take is not None:
            raise QueryError("count, update and delete apply to every matching record; drop limit() and offset()")

        response = await self._source.run(operation, where=self._selection.where, **arguments)

        return msgspec.json.decode(response, type=int)
