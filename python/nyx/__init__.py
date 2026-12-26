"""Typed models and queries over SQLite, Postgres, Scylla, a JSON file or memory."""

from __future__ import annotations

from nyx.columns import desc
from nyx.conditions import contains, ends_with, equals, is_in, is_none, not_, starts_with
from nyx.database import Database
from nyx.errors import (
    DatabaseError,
    DatabaseUnavailable,
    QueryError,
    RecordNotFound,
    SchemaError,
    TransactionClosed,
    TransactionConflict,
    UniqueViolation,
    UnsupportedOperation,
)
from nyx.model import AutoId, Indexed, Model, PrimaryKey, Unique
from nyx.query import Query
from nyx.relations import belongs_to, has_many, has_one, related
from nyx.table import Key, Table

__all__ = (
    "AutoId",
    "Database",
    "DatabaseError",
    "DatabaseUnavailable",
    "Indexed",
    "Key",
    "Model",
    "PrimaryKey",
    "Query",
    "QueryError",
    "RecordNotFound",
    "SchemaError",
    "Table",
    "TransactionClosed",
    "TransactionConflict",
    "Unique",
    "UniqueViolation",
    "UnsupportedOperation",
    "belongs_to",
    "contains",
    "desc",
    "ends_with",
    "equals",
    "has_many",
    "has_one",
    "is_in",
    "is_none",
    "not_",
    "related",
    "starts_with",
)
