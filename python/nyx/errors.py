from __future__ import annotations

from collections.abc import Iterable
from typing import cast

from nyx._native import EngineError

__all__ = (
    "DatabaseError",
    "DatabaseUnavailable",
    "QueryError",
    "RecordNotFound",
    "SchemaError",
    "TransactionClosed",
    "TransactionConflict",
    "UniqueViolation",
    "UnsupportedOperation",
    "from_engine",
)


class DatabaseError(Exception):
    """Base class for every Nyx error. ``model`` names the model involved, when known."""

    model: str | None

    def __init__(self, message: str, model: str | None = None) -> None:
        super().__init__(message)
        self.model = model


class DatabaseUnavailable(DatabaseError):
    """The URL was malformed or the server could not be reached."""


class SchemaError(DatabaseError):
    """A model cannot be stored on this backend, or ``push()`` cannot migrate it safely."""


class QueryError(DatabaseError):
    """A condition, change or sort order does not fit the model."""


class RecordNotFound(DatabaseError):
    """``update`` or ``get_or_raise`` matched no record."""


class UniqueViolation(DatabaseError):
    """A record with the same primary key or unique fields exists. ``fields`` names them."""

    fields: tuple[str, ...]

    def __init__(self, message: str, model: str | None = None, fields: tuple[str, ...] = ()) -> None:
        super().__init__(message, model)
        self.fields = fields


class UnsupportedOperation(DatabaseError):
    """The backend cannot do this without changing its meaning, so it refuses."""


class TransactionConflict(DatabaseError):
    """Another write changed the same data first. Running the transaction again is safe."""


class TransactionClosed(DatabaseError):
    """The transaction was already committed or rolled back."""


_ERRORS_BY_KIND: dict[str, type[DatabaseError]] = {
    "unavailable": DatabaseUnavailable,
    "schema": SchemaError,
    "query": QueryError,
    "not_found": RecordNotFound,
    "unsupported": UnsupportedOperation,
    "conflict": TransactionConflict,
    "closed": TransactionClosed,
}


def from_engine(error: EngineError) -> DatabaseError:
    match cast("tuple[object, ...]", error.args):
        case ("unique", str(message), str(model), fields):
            return UniqueViolation(message, model, tuple(cast("Iterable[str]", fields)))
        case (str(kind), str(message), str() | None as model, _):
            return _ERRORS_BY_KIND.get(kind, DatabaseError)(message, model)
        case _:
            return DatabaseError(str(error))
