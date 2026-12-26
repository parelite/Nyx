from __future__ import annotations

import re
import types
from collections.abc import Iterable
from dataclasses import dataclass
from typing import TYPE_CHECKING, Annotated, Literal, dataclass_transform

import msgspec

from nyx.columns import Column, RelationField
from nyx.errors import SchemaError
from nyx.relations import FieldNames, Relation, field_names

__all__ = ("AutoId", "Indexed", "Marker", "Model", "ModelMeta", "PrimaryKey", "TableOptions", "Unique", "table_options")


@dataclass(frozen=True, slots=True)
class Marker:
    role: Literal["primary", "auto", "unique", "index"]


type PrimaryKey[T] = Annotated[T, Marker("primary")]
type AutoId = Annotated[int, Marker("primary"), Marker("auto")]
"""An int primary key the database assigns: create records with ``0``. Not available on Scylla."""
type Unique[T] = Annotated[T, Marker("unique")]
type Indexed[T] = Annotated[T, Marker("index")]


@dataclass(frozen=True, slots=True)
class TableOptions:
    table: str
    primary_key: tuple[str, ...]
    unique: tuple[tuple[str, ...], ...]
    indexes: tuple[tuple[str, ...], ...]
    partition_key: tuple[str, ...]
    relations: dict[str, Relation]


_OPTIONS: dict[type, TableOptions] = {}


def _snake_case(name: str) -> str:
    return re.sub(r"(?<=[a-z0-9])(?=[A-Z])", "_", name).lower()


def _take_relations(bases: tuple[type, ...], namespace: dict[str, object]) -> dict[str, Relation]:
    """Collects the relations, and leaves ordinary defaults in their place: not included means empty."""
    relations: dict[str, Relation] = {}

    for base in bases:
        if options := _OPTIONS.get(base):
            relations.update(options.relations)

    for name, declared in list(namespace.items()):
        if isinstance(declared, Relation):
            relations[name] = declared
            namespace[name] = msgspec.field(default_factory=list) if declared.kind == "has_many" else None

    return relations


@dataclass_transform(kw_only_default=True, field_specifiers=(msgspec.field,))
class ModelMeta(msgspec.StructMeta):
    """Takes the table options as class keywords. Fields are keyword-only, so required fields
    may follow fields with defaults."""

    def __new__[Meta: ModelMeta](  # noqa: PLR0913, PYI019
        mcls: type[Meta],
        name: str,
        bases: tuple[type, ...],
        namespace: dict[str, object],
        /,
        *,
        table: str | None = None,
        primary_key: FieldNames = (),
        unique: Iterable[FieldNames] = (),
        indexes: Iterable[FieldNames] = (),
        partition_key: FieldNames = (),
        frozen: bool = False,
        rename: Literal["lower", "upper", "camel", "pascal", "kebab"] | None = None,
    ) -> Meta:
        relations = _take_relations(bases, namespace)
        model = super().__new__(mcls, name, bases, namespace, kw_only=True, frozen=frozen, rename=rename)

        if any(isinstance(base, ModelMeta) for base in bases):
            _OPTIONS[model] = TableOptions(
                table=table or _snake_case(name),
                primary_key=field_names(primary_key),
                unique=tuple(field_names(names) for names in unique),
                indexes=tuple(field_names(names) for names in indexes),
                partition_key=field_names(partition_key),
                relations=relations,
            )

        return model

    if not TYPE_CHECKING:
        # Fields are slots, so on the class they are member descriptors; hand out columns
        # instead. Instances never go through the metaclass, so attribute access stays native.
        def __getattribute__(cls, name: str) -> object:  # noqa: N805
            attribute = super().__getattribute__(name)

            if type(attribute) is not types.MemberDescriptorType:
                return attribute

            options = _OPTIONS.get(cls)

            if options is not None and name in options.relations:
                return RelationField(cls, name)

            return Column(cls, name)


class Model(msgspec.Struct, metaclass=ModelMeta):
    """Base class for database models. Instances are plain msgspec structs.

    ::

        class Warning(Model, unique=[("guild_id", "case")]):
            id: AutoId = 0
            guild_id: Indexed[int]
            case: int
            reason: str | None = None

    ``int``, ``float``, ``bool``, ``str``, ``bytes``, ``datetime``, ``UUID``, int and str enums
    and ``Literal`` get a column of their own type. Anything else is stored as JSON.
    """


def table_options(model: type[Model]) -> TableOptions:
    options = _OPTIONS.get(model)

    if options is None:
        raise SchemaError(f"{model.__name__} is not a model; subclass nyx.Model")

    return options
