"""Reads a model's annotations into the schema the engine builds tables from."""

from __future__ import annotations

import datetime as dt
import functools
import operator
import types
import typing
import uuid
from dataclasses import dataclass
from typing import Annotated, Literal, TypeAliasType, cast, get_args, get_origin, get_type_hints

import msgspec

from nyx.errors import SchemaError
from nyx.model import Marker, Model, ModelMeta, table_options
from nyx.relations import Relation

__all__ = ("model_schema", "primary_key", "relation_target", "relation_targets")

type Kind = Literal["int", "float", "bool", "text", "bytes", "json", "timestamp", "uuid"]

# Order matters: bool is an int and datetime is a date. Dates and times are ISO strings, which
# sort in time order.
_KINDS: tuple[tuple[type | tuple[type, ...], Kind], ...] = (
    (bool, "bool"),
    (int, "int"),
    (float, "float"),
    (str, "text"),
    ((bytes, bytearray), "bytes"),
    (dt.datetime, "timestamp"),
    ((dt.date, dt.time), "text"),
    (uuid.UUID, "uuid"),
)


@dataclass(frozen=True, slots=True)
class _Columns:
    fields: list[dict[str, object]]
    primary_key: tuple[str, ...]
    unique: list[tuple[str, ...]]
    indexes: list[tuple[str, ...]]


def _type_arguments(annotation: object) -> tuple[object, ...]:
    return cast("tuple[object, ...]", get_args(annotation))


def _type_hints(model: type[Model]) -> dict[str, object]:
    return cast("dict[str, object]", get_type_hints(model, include_extras=True))


def _unwrap(annotation: object) -> tuple[object, set[str]]:
    """The plain type behind aliases such as ``PrimaryKey[int]``, and the roles they mark."""
    roles: set[str] = set()

    while True:
        origin = get_origin(annotation)

        if isinstance(annotation, TypeAliasType):
            annotation = cast("object", annotation.__value__)
        elif isinstance(origin, TypeAliasType):
            # A generic alias: substitute the arguments into its value.
            annotation = cast("object", operator.getitem(origin.__value__, get_args(annotation)))
        elif origin is Annotated:
            annotation, *metadata = _type_arguments(annotation)
            roles.update(marker.role for marker in metadata if isinstance(marker, Marker))
        else:
            return annotation, roles


def _literal_kind(choices: tuple[object, ...]) -> Kind:
    kinds: set[Kind] = {_type_kind(type(choice)) for choice in choices}

    return kinds.pop() if len(kinds) == 1 else "json"


def _type_kind(python_type: type) -> Kind:
    for base, kind in _KINDS:
        if issubclass(python_type, base):
            return kind

    return "json"


def _column_kind(annotation: object) -> tuple[Kind, bool]:
    """The column type and whether it is optional."""
    origin = get_origin(annotation)
    arguments = _type_arguments(annotation)

    # Optional[X] still has typing.Union as its origin; X | None has types.UnionType.
    if origin is types.UnionType or origin is typing.Union:  # pyright: ignore[reportDeprecated]
        choices = [argument for argument in arguments if argument is not types.NoneType]
        is_optional = len(choices) < len(arguments)
        kind = _column_kind(_unwrap(choices[0])[0])[0] if len(choices) == 1 else "json"

        return kind, is_optional

    if origin is Literal:
        return _literal_kind(arguments), False

    return _type_kind(annotation) if isinstance(annotation, type) else "json", False


def _default(field: msgspec.structs.FieldInfo) -> dict[str, object]:
    """What existing rows get when the column is added. A ``default_factory`` counts: it is called
    once, so a new ``list[int]`` field can join a table that has rows."""
    default = cast("object", field.default)
    factory = cast("object", field.default_factory)

    if default is msgspec.NODEFAULT and callable(factory):
        default = factory()

    if default is msgspec.NODEFAULT:
        return {}

    try:
        return {"default": msgspec.to_builtins(default)}
    except TypeError:
        return {}


@functools.cache
def _columns(model: type[Model]) -> _Columns:
    options = table_options(model)
    annotations = _type_hints(model)
    fields: list[dict[str, object]] = []
    marked: dict[str, list[tuple[str, ...]]] = {"primary": [], "auto": [], "unique": [], "index": []}

    for field in msgspec.structs.fields(model):
        if field.name in options.relations:
            continue

        annotation, roles = _unwrap(annotations[field.name])
        kind, is_optional = _column_kind(annotation)

        for role in roles:
            marked[role].append((field.name,))

        fields.append(
            {
                "name": field.name,
                "column": field.encode_name,
                "kind": kind,
                "nullable": is_optional,
                "auto": "auto" in roles,
                **_default(field),
            }
        )

    if options.primary_key and marked["primary"]:
        raise SchemaError(f"{model.__name__}: use either primary_key= or a PrimaryKey field, not both")

    return _Columns(
        fields=fields,
        primary_key=options.primary_key or tuple(name for (name,) in marked["primary"]),
        unique=[*options.unique, *marked["unique"]],
        indexes=[*options.indexes, *marked["index"]],
    )


def primary_key(model: type[Model]) -> tuple[str, ...]:
    return _columns(model).primary_key


def relation_target(model: type[Model], name: str) -> type[Model]:
    """The model a relation field points at, read from its annotation."""
    annotation, _ = _unwrap(_type_hints(model)[name])
    candidates = (*_type_arguments(annotation), annotation)
    target = next((candidate for candidate in candidates if isinstance(candidate, ModelMeta)), None)

    if target is None:
        raise SchemaError(
            f"{model.__name__}.{name}: annotate a relation with the model, as list[Warning] or Guild | None"
        )

    return cast("type[Model]", target)


def relation_targets(model: type[Model]) -> list[type[Model]]:
    return [relation_target(model, name) for name in table_options(model).relations]


def _relation_schema(model: type[Model], name: str, column: str, relation: Relation) -> dict[str, object]:
    target = relation_target(model, name)

    if relation.kind == "belongs_to":
        local, remote = relation.by, relation.references or primary_key(target)
    else:
        local, remote = relation.references or primary_key(model), relation.by

    return {
        "name": name,
        "column": column,
        "target": target.__name__,
        "local": local,
        "remote": remote,
        "many": relation.kind == "has_many",
    }


def model_schema(model: type[Model]) -> dict[str, object]:
    options = table_options(model)
    columns = _columns(model)
    encoded_names = {field.name: field.encode_name for field in msgspec.structs.fields(model)}

    return {
        "name": model.__name__,
        "table": options.table,
        "fields": columns.fields,
        "primary_key": columns.primary_key,
        "unique": columns.unique,
        "indexes": columns.indexes,
        "partition_key": options.partition_key,
        "relations": [
            _relation_schema(model, name, encoded_names[name], relation) for name, relation in options.relations.items()
        ],
    }
