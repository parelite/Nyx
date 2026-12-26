from __future__ import annotations

import asyncio
import os
from collections.abc import Awaitable, Callable
from datetime import UTC, datetime
from pathlib import Path
from typing import Literal, final

import msgspec
import pytest

from nyx import (
    AutoId,
    Database,
    Indexed,
    Model,
    PrimaryKey,
    QueryError,
    RecordNotFound,
    SchemaError,
    Table,
    UniqueViolation,
    UnsupportedOperation,
    belongs_to,
    contains,
    desc,
    has_many,
    has_one,
    is_in,
    is_none,
    not_,
    related,
)


class Guild(Model, table="py_guilds"):
    id: PrimaryKey[int]
    name: str = ""
    prefix: str = "!"
    plan: Literal["free", "pro"] = "free"
    members: list[Member] = has_many("guild_id")
    settings: Settings | None = has_one("guild_id")


class Settings(Model, table="py_settings"):
    guild_id: PrimaryKey[int]
    welcome: str | None = None


class Member(Model, table="py_members", primary_key=("guild_id", "user_id")):
    guild_id: int
    user_id: int
    name: Indexed[str]
    xp: int = 0
    joined: datetime = datetime(2026, 1, 1, tzinfo=UTC)
    nick: str | None = None
    roles: list[int] = msgspec.field(default_factory=list)
    guild: Guild | None = belongs_to("guild_id")
    strikes: list[Strike] = has_many(("guild_id", "user_id"))


class Strike(Model, table="py_strikes", primary_key=("guild_id", "user_id", "number")):
    guild_id: int
    user_id: int
    number: int
    reason: str
    member: Member | None = belongs_to(("guild_id", "user_id"))


class Note(Model, table="py_notes", unique=[("guild_id", "slug")]):
    id: AutoId = 0
    guild_id: int
    slug: str
    body: str = ""


@final
class Bot(Database):
    guilds = Table(Guild)
    members = Table(Member)


type Backend = Literal["memory", "json", "sqlite", "postgres", "scylla"]


def _url(backend: Backend, tmp_path: Path) -> str | None:
    match backend:
        case "memory":
            return "memory://"
        case "json":
            return f"json://{(tmp_path / 'db.json').as_posix()}"
        case "sqlite":
            return f"sqlite://{(tmp_path / 'db.sqlite').as_posix()}"
        case "postgres":
            return os.environ.get("NYX_TEST_POSTGRES")
        case "scylla":
            return os.environ.get("NYX_TEST_SCYLLA")


def _run(backend: Backend, tmp_path: Path, test: Callable[[Bot], Awaitable[None]]) -> None:
    url = _url(backend, tmp_path)
    if url is None:
        reason = f"set NYX_TEST_{backend.upper()} to run against {backend}"
        # CI sets this so a missing server fails the run instead of skipping its backend.
        if os.environ.get("NYX_REQUIRE_SERVERS") == "1":
            pytest.fail(reason)
        pytest.skip(reason)

    async def main() -> None:
        async with Bot(url) as db:
            _ = await db.push()
            for model in (Guild, Settings, Member, Strike):
                _ = await db[model].where().delete()
            await test(db)

    asyncio.run(main())


BACKENDS: list[Backend] = ["memory", "json", "sqlite", "postgres", "scylla"]


async def _seed(db: Bot) -> None:
    _ = await db.guilds.create(Guild(id=1, name="one"))
    _ = await db.guilds.create(Guild(id=2, name="two", plan="pro"))
    _ = await db[Settings].create(Settings(guild_id=1, welcome="hi"))
    for user, name, xp in [(1, "Ann", 30), (2, "ben", 10), (3, "Cat", 20)]:
        _ = await db.members.create(Member(guild_id=1, user_id=user, name=name, xp=xp))
    _ = await db.members.create(Member(guild_id=2, user_id=1, name="Ann", xp=5, nick="a"))
    for number, reason in [(1, "spam"), (2, "caps")]:
        _ = await db[Strike].create(Strike(guild_id=1, user_id=1, number=number, reason=reason))


@pytest.mark.parametrize("backend", BACKENDS)
def test_queries_read_like_python(backend: Backend, tmp_path: Path) -> None:
    async def check(db: Bot) -> None:
        await _seed(db)
        top = await db.members.where(Member.guild_id == 1).order_by(desc(Member.xp)).limit(2)
        assert [member.name for member in top] == ["Ann", "Cat"]
        assert [member.user_id for member in await db.members.where(Member.guild_id == 1).offset(1)] == [2, 3]

        mixed = await db.members.where(Member.guild_id == 1, (Member.xp > 25) | (Member.name == "ben"))
        assert [member.user_id for member in mixed] == [1, 2]
        assert [member.user_id for member in await db.members.where(guild_id=1, name="Cat")] == [3]
        picked = await db.members.where(Member.guild_id == 1, is_in(Member.user_id, [1, 3]))
        assert [member.user_id for member in picked] == [1, 3]
        found = await db.members.where(Member.guild_id == 1, contains(Member.name, "A", ignore_case=True)).all()
        assert [member.user_id for member in found] == [1, 3]
        assert [member.user_id for member in await db.members.where(Member.name.startswith("C"))] == [3]
        assert await db.members.where(not_(is_none(Member.nick))).count() == 1
        assert await db.members.where(Member.nick != "a").count() == 0, "None never matches, as in SQL"
        assert await db.members.where(Member.guild_id == 9).exists() is False
        assert await db.guilds.where(Guild.plan == "pro").count() == 1

        member = await db.members.get((1, 2))
        assert member is not None
        assert member.joined == datetime(2026, 1, 1, tzinfo=UTC)
        assert member.roles == []
        assert await db.members.get((1, 9)) is None
        assert (await db.guilds.get(2)) == Guild(id=2, name="two", plan="pro")

    _run(backend, tmp_path, check)


@pytest.mark.parametrize("backend", BACKENDS)
def test_writes(backend: Backend, tmp_path: Path) -> None:
    async def check(db: Bot) -> None:
        await _seed(db)
        with pytest.raises(UniqueViolation) as caught:
            _ = await db.guilds.create(Guild(id=1))
        assert caught.value.model == "Guild"

        bumped = await db.members.update((1, 2), xp=Member.xp + 5, nick="b")
        assert (bumped.xp, bumped.nick) == (15, "b")
        assert await db.members.where(Member.guild_id == 1, Member.xp < 25).update(xp=Member.xp * 2) == 2
        assert [member.xp for member in await db.members.where(guild_id=1)] == [30, 30, 40]
        with pytest.raises(RecordNotFound):
            _ = await db.members.update((1, 9), xp=1)
        with pytest.raises(QueryError, match="same field"):
            _ = await db.members.update((1, 2), xp=Member.user_id + 1)

        created = await db.guilds.get_or_create(3)
        assert (created.id, created.prefix) == (3, "!")
        assert await db.guilds.get_or_create(3) == created
        created.prefix = "?"
        assert (await db.save(created)).prefix == "?"
        assert (await db.guilds.upsert(Guild(id=3), prefix=">")).prefix == ">"

        assert await db.guilds.delete(3) is True
        assert await db.guilds.delete(3) is False
        assert await db.members.where(Member.guild_id == 2).delete() == 1
        assert await db.members.create_many([Member(guild_id=4, user_id=user, name="x") for user in (1, 2)]) == 2

    _run(backend, tmp_path, check)


@pytest.mark.parametrize("backend", BACKENDS)
def test_include_loads_relations(backend: Backend, tmp_path: Path) -> None:
    async def check(db: Bot) -> None:
        await _seed(db)
        guilds = await db.guilds.include(
            Guild.settings,
            related(Guild.members, Member.xp >= 10, order_by=desc(Member.xp), limit=2, include=[Member.strikes]),
        )
        one, two = guilds
        assert one.settings is not None
        assert one.settings.welcome == "hi"
        assert two.settings is None
        assert [member.name for member in one.members] == ["Ann", "Cat"]
        assert [strike.reason for strike in one.members[0].strikes] == ["spam", "caps"]
        assert two.members == [], "filtered out by xp >= 10"

        ann = await db.members.where(guild_id=1, user_id=1).include(Member.guild, Member.strikes).first()
        assert ann is not None
        assert ann.guild is not None
        assert (ann.guild.name, len(ann.strikes)) == ("one", 2)
        strike = await db[Strike].include(related(Strike.member, include=[Member.guild])).first()
        assert strike is not None
        assert strike.member is not None
        assert strike.member.guild is not None

        plain = await db.members.get((1, 1))
        assert plain is not None
        assert (plain.strikes, plain.guild) == ([], None), "not included, not loaded"
        ann.name = "Anne"
        _ = await db.save(ann)
        assert (await db.members.get_or_raise((1, 1))).name == "Anne", "saving ignores loaded relations"

        with pytest.raises(QueryError, match="not a relation of Member"):
            _ = db.members.include(Guild.members)
        with pytest.raises(QueryError, match="a Member query got a condition on Guild"):
            _ = db.members.where(Guild.id == 1)

    _run(backend, tmp_path, check)


@pytest.mark.parametrize("backend", BACKENDS)
def test_text_and_time_behave_the_same_on_every_backend(backend: Backend, tmp_path: Path) -> None:
    async def check(db: Bot) -> None:
        names = ["Émile", "émile", "Zoë", "zed", "Ann"]
        joined = datetime(2026, 3, 1, 12, 0, 0, 123456, tzinfo=UTC)
        for user, name in enumerate(names, 1):
            _ = await db.members.create(Member(guild_id=1, user_id=user, name=name, joined=joined))

        ordered = await db.members.order_by(Member.name)
        assert [member.name for member in ordered] == sorted(names), "code point order, whatever the server locale"
        found = await db.members.where(contains(Member.name, "ÉMI", ignore_case=True))
        assert [member.name for member in found] == ["Émile", "émile"], "case is ignored beyond ASCII"

        member = await db.members.get_or_raise((1, 1))
        # Scylla timestamps hold milliseconds; the others hold what Python does.
        assert member.joined == (joined.replace(microsecond=123000) if backend == "scylla" else joined)
        assert await db.members.where(Member.joined == joined).count() == len(names)

    _run(backend, tmp_path, check)


def test_relation_targets_register_themselves(tmp_path: Path) -> None:
    async def main() -> None:
        db = await Database(f"sqlite://{(tmp_path / 'r.db').as_posix()}", models=[Guild]).connect(push=True)
        assert set(db.models) == {Guild, Member, Settings, Strike}
        await db.close()

    asyncio.run(main())


def test_auto_ids_unique_keys_and_transactions(tmp_path: Path) -> None:
    async def main() -> None:
        url = f"sqlite://{(tmp_path / 'notes.db').as_posix()}"
        async with Database(url, models=[Note]) as db:
            _ = await db.push()
            notes = db[Note]
            first = await notes.create(Note(guild_id=1, slug="rules"))
            assert first.id == 1
            assert (await notes.get(guild_id=1, slug="rules")) == first
            with pytest.raises(UniqueViolation) as caught:
                _ = await notes.create(Note(guild_id=1, slug="rules"))
            assert caught.value.fields == ("guild_id", "slug")

            async with db.transaction() as transaction:
                _ = await transaction[Note].create(Note(guild_id=1, slug="faq"))

            async def fail() -> None:
                async with db.transaction() as transaction:
                    _ = await transaction[Note].create(Note(guild_id=1, slug="lost"))
                    raise RuntimeError("boom")

            with pytest.raises(RuntimeError, match="boom"):
                await fail()
            assert [note.slug for note in await notes.order_by(Note.slug)] == ["faq", "rules"]

    asyncio.run(main())


def test_misuse_fails_with_a_clear_message() -> None:
    async def main() -> None:
        async with Bot("memory://") as db:
            with pytest.raises(TypeError, match=r"& and \|"):
                _ = bool(Member.xp > 1)
            with pytest.raises(QueryError, match="not on an instance"):
                _ = db.members.where(Member(guild_id=1, user_id=1, name="x").xp > 1)
            with pytest.raises(QueryError, match="pass a tuple"):
                _ = await db.members.get(1)
            with pytest.raises(QueryError, match="limit"):
                _ = await db.members.where().limit(1).delete()
            with pytest.raises(SchemaError, match="not registered"):
                _ = db[Note]
            async with db.transaction() as transaction:
                with pytest.raises(UnsupportedOperation, match="nested"):
                    async with transaction.transaction():
                        pass

    asyncio.run(main())


def test_password_is_hidden_in_repr() -> None:
    assert "hunter2" not in repr(Database("postgres://bot:hunter2@db.local/nyx"))


class Settled(Model, table="evolving"):
    id: PrimaryKey[int]
    name: str = ""


class Evolved(Model, table="evolving"):
    id: PrimaryKey[int]
    name: str = ""
    tags: list[int] = msgspec.field(default_factory=list[int])


def test_a_new_column_with_a_default_factory_fills_existing_rows(tmp_path: Path) -> None:
    async def main() -> None:
        url = f"sqlite://{(tmp_path / 'evolving.db').as_posix()}"
        async with Database(url, models=[Settled]) as db:
            _ = await db.push()
            _ = await db[Settled].create(Settled(id=1, name="old"))
        async with Database(url, models=[Evolved]) as db:
            _ = await db.push()
            assert await db[Evolved].get(1) == Evolved(id=1, name="old", tags=[])

    asyncio.run(main())
