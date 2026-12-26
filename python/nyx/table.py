from __future__ import annotations

import datetime as dt
import uuid
from collections.abc import Awaitable, Iterable, Mapping
from typing import Protocol, Self, cast, overload, override

import msgspec

from nyx._native import EngineError
from nyx.errors import QueryError, RecordNotFound, UnsupportedOperation, from_engine
from nyx.model import Model, table_options
from nyx.query import Query, encode_changes
from nyx.schema import primary_key

__all__ = ("Connection", "Key", "Runner", "Table", "raise_typed")

type Key = int | str | bytes | uuid.UUID | dt.datetime | tuple[object, ...]
"""A primary key value, or a tuple of them for a key over several fields."""


class Runner(Protocol):
    def run(self, request: bytes, /) -> Awaitable[bytes]: ...


class Connection(Protocol):
    def runner(self) -> Runner: ...
    def __getitem__[M: Model](self, model: type[M], /) -> Table[M]: ...


async def raise_typed[T](operation: Awaitable[T]) -> T:
    """Awaits an engine call and raises its errors as the classes in ``nyx.errors``."""
    try:
        return await operation
    except EngineError as error:
        raise from_engine(error) from None


class Table[M: Model]:
    """One model's records. Declare it on a :class:`Database` subclass for a typed attribute
    (``db.guilds``), or index the database with the model (``db[Guild]``)."""

    __slots__: tuple[str, ...] = ("_connection", "_model", "_record", "_records")

    _model: type[M]
    _connection: Connection | None
    _record: msgspec.json.Decoder[M]
    _records: msgspec.json.Decoder[list[M]]

    def __init__(self, model: type[M], connection: Connection | None = None) -> None:
        self._model = model
        self._connection = connection
        self._record = msgspec.json.Decoder(model)
        self._records = msgspec.json.Decoder(list[model])  # pyright: ignore[reportInvalidTypeForm]

    @overload
    def __get__(self, instance: None, owner: type[object], /) -> Self: ...
    @overload
    def __get__(self, instance: Connection, owner: type[object], /) -> Table[M]: ...
    def __get__(self, instance: Connection | None, owner: type[object], /) -> Self | Table[M]:
        return self if instance is None else instance[self._model]

    @override
    def __repr__(self) -> str:
        return f"Table({self._model.__name__})"

    @property
    def model(self) -> type[M]:
        return self._model

    async def run(self, operation: str, **arguments: object) -> bytes:
        if self._connection is None:
            raise UnsupportedOperation(f"{self!r} is not bound to a database; use it through a Database instance")

        request = msgspec.json.encode({"model": self._model.__name__, "op": operation, **arguments})

        return await raise_typed(self._connection.runner().run(request))

    def decode_all(self, response: bytes) -> list[M]:
        return self._records.decode(response)

    def decode_optional(self, response: bytes) -> M | None:
        return None if response == b"null" else self._record.decode(response)

    def where(self, *conditions: object, **equals: object) -> Query[M]:
        return Query(self).where(*conditions, **equals)

    def order_by(self, *fields: object) -> Query[M]:
        return Query(self).order_by(*fields)

    def include(self, *relations: object) -> Query[M]:
        return Query(self).include(*relations)

    async def all(self) -> list[M]:
        return await Query(self).all()

    async def count(self) -> int:
        return await Query(self).count()

    async def get(self, key: Key | None = None, /, **fields: object) -> M | None:
        """One record by primary key (``get(guild_id)``), by a key over several fields
        (``get((guild_id, user_id))``) or by unique fields (``get(name="rules")``)."""
        return self.decode_optional(await self.run("find_unique", where=self._key_or_fields(key, fields)))

    async def get_or_raise(self, key: Key | None = None, /, **fields: object) -> M:
        record = await self.get(key, **fields)

        if record is None:
            raise RecordNotFound(f"no {self._model.__name__} record matched", self._model.__name__)

        return record

    async def get_or_create(self, key: Key | None = None, /, **fields: object) -> M:
        """The record with this key, or a new one made from the key and the model's defaults.
        Two concurrent calls never create two records."""
        where = self._key_or_fields(key, fields)

        try:
            record = self._model(**where)
        except TypeError as error:
            raise QueryError(f"{self._model.__name__} needs more than its key to be created: {error}") from None

        return self._record.decode(await self.run("upsert", where=where, create=record, update={}))

    async def create(self, record: M) -> M:
        """Inserts the record and returns it as stored, with an ``AutoId`` filled in.
        Raises :class:`~nyx.errors.UniqueViolation` if its key is taken."""
        return self._record.decode(await self.run("create", data=record))

    async def create_many(self, records: Iterable[M], *, skip_duplicates: bool = False) -> int:
        """Inserts every record, or none if a key is taken. ``skip_duplicates`` skips taken keys
        instead. Returns how many were inserted."""
        response = await self.run("create_many", data=list(records), skip_duplicates=skip_duplicates)

        return msgspec.json.decode(response, type=int)

    async def save(self, record: M) -> M:
        """Writes every field of the record, inserting it if its key is new."""
        not_updated = {*primary_key(self._model), *table_options(self._model).relations}
        fields = {
            name: cast("object", getattr(record, name)) for name in record.__struct_fields__ if name not in not_updated
        }

        return self._record.decode(await self.run("upsert", where=self._key(record), create=record, update=fields))

    async def update(self, target: M | Key, /, **changes: object) -> M:
        """Changes one record, given by key or as a record, and returns its new state.
        Raises :class:`~nyx.errors.RecordNotFound` if it does not exist."""
        return self._record.decode(await self.run("update", where=self._key(target), data=encode_changes(changes)))

    async def upsert(self, record: M, /, **changes: object) -> M:
        """Applies ``changes`` to the stored record with ``record``'s key, or inserts ``record``."""
        response = await self.run("upsert", where=self._key(record), create=record, update=encode_changes(changes))

        return self._record.decode(response)

    async def delete(self, target: M | Key, /) -> bool:
        """Deletes one record. Returns whether it existed."""
        try:
            _ = await self.run("delete", where=self._key(target))
        except RecordNotFound:
            return False

        return True

    def _key_or_fields(self, key: Key | None, fields: Mapping[str, object]) -> dict[str, object]:
        if key is not None and fields:
            raise QueryError("give either a key or field=value pairs, not both")

        if key is not None:
            return self._key(key)

        if not fields:
            raise QueryError("give the primary key or field=value pairs")

        return dict(fields)

    def _key(self, target: M | Key) -> dict[str, object]:
        names = primary_key(self._model)

        if isinstance(target, self._model):
            return {name: cast("object", getattr(target, name)) for name in names}

        values = target if isinstance(target, tuple) else (target,)

        if len(values) != len(names):
            raise QueryError(
                f"{self._model.__name__}'s key is ({', '.join(names)}); pass a tuple with a value for each"
            )

        return dict(zip(names, values, strict=True))
