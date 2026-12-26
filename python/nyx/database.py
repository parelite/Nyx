from __future__ import annotations

import contextlib
import copy
from collections.abc import AsyncGenerator, Iterable
from typing import Self, cast, override
from urllib.parse import urlsplit, urlunsplit

import msgspec

from nyx._native import Engine, EngineError, Session
from nyx.errors import DatabaseUnavailable, SchemaError, UnsupportedOperation
from nyx.model import Model
from nyx.schema import model_schema, relation_targets
from nyx.table import Runner, Table, raise_typed

__all__ = ("Database",)


def _hide_password(url: str) -> str:
    parts = urlsplit(url)

    if parts.password is None:
        return url

    _, host = parts.netloc.rsplit("@", 1)

    return urlunsplit(parts._replace(netloc=f"{parts.username or ''}:***@{host}"))


def _with_related(models: Iterable[type[Model]]) -> dict[type[Model], None]:
    """These models and every model their relations reach, in order and without repeats."""
    found = dict.fromkeys(models)
    pending = list(found)

    while pending:
        targets = [target for target in relation_targets(pending.pop()) if target not in found]
        found.update(dict.fromkeys(targets))
        pending.extend(targets)

    return found


class Database:
    """A connection to one database.

    Subclass it with a :class:`Table` per model, or pass ``models=`` and use ``db[Model]``.
    :meth:`push` creates missing tables, columns and indexes.
    """

    _url: str
    _models: dict[type[Model], None]
    _tables: dict[type[Model], Table[Model]]
    _engine: Engine | None
    _session: Session | None

    def __init__(self, url: str, *, models: Iterable[type[Model]] = ()) -> None:
        self._url = url
        self._models = dict.fromkeys([*self._declared_models(), *models])
        self._tables = {}
        self._engine = None
        self._session = None

    @classmethod
    def _declared_models(cls) -> list[type[Model]]:
        attributes = [
            attribute
            for base in reversed(cls.__mro__)
            for attribute in cast("Iterable[object]", base.__dict__.values())
        ]

        return [cast("Table[Model]", attribute).model for attribute in attributes if isinstance(attribute, Table)]

    @override
    def __repr__(self) -> str:
        state = self._engine.backend if self._engine else "not connected"

        return f"{type(self).__name__}({_hide_password(self._url)!r}, {state})"

    @property
    def models(self) -> tuple[type[Model], ...]:
        return tuple(self._models)

    @property
    def backend(self) -> str:
        """``"memory"``, ``"json"``, ``"sqlite"``, ``"postgres"`` or ``"scylla"``."""
        return self._connected_engine().backend

    @property
    def in_transaction(self) -> bool:
        return self._session is not None

    def _connected_engine(self) -> Engine:
        if self._engine is None:
            raise DatabaseUnavailable("the database is not connected; call connect() or use `async with`")

        return self._engine

    def runner(self) -> Runner:
        return self._session or self._connected_engine()

    def __getitem__[M: Model](self, model: type[M], /) -> Table[M]:
        if model not in self._models:
            raise SchemaError(f"{model.__name__} is not registered; declare a Table for it or pass it in models=")

        if model not in self._tables:
            self._tables[model] = cast("Table[Model]", Table(model, self))

        return cast("Table[M]", self._tables[model])

    async def connect(self, *, push: bool = False) -> Self:
        """Connects, and with ``push=True`` also creates missing tables and columns."""
        if self._engine is None:
            self._models = _with_related(self._models)
            schema = msgspec.json.encode({"models": [model_schema(model) for model in self._models]})
            self._engine = await raise_typed(Engine.connect(self._url, schema))

        if push:
            _ = await self.push()

        return self

    async def close(self) -> None:
        """Closes the connection pool. A JSON database writes any pending change first."""
        if self._engine is None:
            return

        engine, self._engine = self._engine, None
        await raise_typed(engine.close())

    async def push(self) -> list[str]:
        """Creates missing tables, columns and indexes. Nothing is dropped or altered.
        Returns a line per change made."""
        return await raise_typed(self._connected_engine().push())

    async def __aenter__(self) -> Self:
        return await self.connect()

    async def __aexit__(self, *_: object) -> None:
        await self.close()

    async def save[M: Model](self, record: M) -> M:
        """``db.save(guild)`` is ``db[Guild].save(guild)``."""
        return await self[type(record)].save(record)

    async def delete(self, record: Model) -> bool:
        return await self[type(record)].delete(record)

    @contextlib.asynccontextmanager
    async def transaction(self) -> AsyncGenerator[Self]:
        """Yields a copy of this database whose queries run in one transaction. It commits
        when the block ends and rolls back if the block raises.

        On the JSON and memory backends, the commit raises :class:`~nyx.errors.TransactionConflict`
        if another write changed a table the transaction used. Scylla has no transactions.
        """
        if self._session is not None:
            raise UnsupportedOperation("transactions cannot be nested")

        session = await raise_typed(self._connected_engine().begin())
        transaction = copy.copy(self)
        vars(transaction).update(_session=session, _tables={})

        try:
            yield transaction
        except BaseException:
            with contextlib.suppress(EngineError):
                await session.rollback()

            raise

        await raise_typed(session.commit())
