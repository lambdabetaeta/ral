"""What the chat servers share: settings, the two event methods, the shape of an event, errors, and serving."""

import asyncio
import hmac
import os
from collections.abc import AsyncGenerator, Awaitable, Callable, Iterable, Iterator
from contextlib import aclosing, contextmanager
from dataclasses import dataclass, field
from datetime import datetime
from functools import cached_property, partial
from pathlib import Path
from typing import Annotated, Any

import uvicorn
from mcp.server.extension import Extension, MethodBinding
from mcp.server.mcpserver import MCPServer
from mcp.shared.exceptions import MCPError
from mcp_types import INTERNAL_ERROR, INVALID_PARAMS, RequestParams
from pydantic import BaseModel, Field, ValidationError

HOLD = 40.0  # the most that a look or a tool call takes; exarch waits 60
Cursor = Annotated[str, Field(pattern="^[0-9]{1,19}$")]


def secret(variable: str) -> bytes:
    """What the file named by the environment variable holds, which must be something."""
    path = os.environ[variable]
    if not (held := Path(path).read_bytes().strip()):
        raise SystemExit(f"{variable}: the file {path} is empty; write the secret in it")
    return held


def served_channels() -> frozenset[str]:
    """The channels of CHAT_CHANNELS."""
    if not (channels := frozenset(part.strip() for part in os.environ["CHAT_CHANNELS"].split(",")) - {""}):
        raise SystemExit("CHAT_CHANNELS names no channel")
    return channels


class Arguments(BaseModel, extra="forbid", strict=True):
    """What `message` is listened for with."""

    channel: str
    every_message: bool = Field(False, description="every message of others, not only those that mention you")


class PollParams(RequestParams):
    """The parameters of `events/poll`."""

    name: str
    arguments: dict[str, Any] = {}
    cursor: Cursor | None = None
    maxEvents: int = 10


@dataclass(frozen=True)
class Message:
    """A message of either service."""

    id: int
    time: datetime
    author: str
    author_id: int
    text: str


def event(asked: Arguments, message: Message) -> dict[str, Any]:
    """A message as `events/poll` gives it."""
    note = {} if asked.every_message else {"note": "other messages may lie before this one: `read` shows them"}
    data = asked.model_dump(exclude={"every_message"}) | {
        "id": str(message.id),
        "from": message.author[:60],
        "from_id": str(message.author_id),
        "cut": len(message.text) > 600,
        **note,
        "text": message.text[:600],  # last, as exarch cuts a long event at its end
    }
    return {"eventId": str(message.id), "name": "message", "timestamp": message.time.isoformat(), "data": data}


def listing(messages: Iterable[Message]) -> str:
    """Messages as `read` shows them, one to a line."""
    lines = (f"{m.id} {m.time:%F %H:%MZ} {m.author!r} ({m.author_id}): {m.text!r}" for m in messages)
    return "\n".join(lines) or "no messages"


class Events(Extension):
    """The events extension, for polling alone."""

    identifier = "io.modelcontextprotocol/events"

    def __init__(self, *bindings: MethodBinding) -> None:
        self.bindings = bindings

    def methods(self) -> tuple[MethodBinding, ...]:
        """The two methods."""
        return self.bindings


@dataclass(frozen=True)
class Chat[A: Arguments]:
    """What a service gives, and the server made of it."""

    service: str
    arguments: type[A]
    refusal: type[Exception]  # what is raised when the service answers, and says no
    newest: Callable[[A], Awaitable[int]]  # the id that stands for now, 0 where nothing is written
    # For ever, page by page after an id: the messages of a page that count, oldest first, and the last id
    # looked at. It waits between pages where there is nothing more to read.
    pages: Callable[[A, int], AsyncGenerator[tuple[list[Message], int]]]
    channels: frozenset[str] = field(default_factory=served_channels)
    token: bytes = field(default_factory=lambda: secret("CHAT_TOKEN_FILE"))

    def asked(self, arguments: dict[str, Any]) -> A:
        """The arguments, if they are right and name a served channel."""
        try:
            asked = self.arguments.model_validate(arguments)
        except ValidationError as why:
            raise MCPError(INVALID_PARAMS, f"wrong arguments: {why}") from why
        if asked.channel not in self.channels:
            served = ", ".join(sorted(self.channels))
            raise MCPError(INVALID_PARAMS, f"this server serves only the channels {served}")
        return asked

    @contextmanager
    def failing(self, failure: Callable[[str], Exception], lost: str = "") -> Iterator[None]:
        """Raise what goes wrong at the service as `failure`, with its reason, which MCP would hide."""
        try:
            yield
        except MCPError:
            raise
        except self.refusal as why:
            raise failure(f"{self.service} failed: {type(why).__name__}: {why}") from why
        except Exception as why:
            raise failure(f"no answer from {self.service} ({type(why).__name__}: {why}){lost}") from why

    async def look(self, asked: A, after: int, most: int) -> tuple[list[Message], int]:
        """Up to `most` events after `after`, waited for up to HOLD, and the cursor past what was looked at."""
        looked = False
        try:
            async with asyncio.timeout(HOLD), aclosing(self.pages(asked, after)) as pages:
                async for found, after in pages:
                    # The cursor never passes an event that is not given.
                    if len(found) >= most:
                        return found[:most], found[most - 1].id
                    if found:
                        return found, after
                    looked = True
        except TimeoutError:
            if not looked:
                raise
        return [], after

    async def listed(self, _context: object, _params: RequestParams) -> dict[str, Any]:
        """Answer `events/list`."""
        description = (
            "Somebody mentioned you there, or with `every_message` wrote there at all. "
            "`read` shows what else was written, and the whole of a message that is `cut`."
        )
        message = {
            "name": "message",
            "description": description,
            "inputSchema": self.arguments.model_json_schema(),
            "payloadSchema": {"type": "object"},
            "delivery": ["poll"],
        }
        return {"events": [message]}

    async def poll(self, _context: object, params: PollParams) -> dict[str, Any]:
        """Answer `events/poll`: without a cursor, one that stands for now."""
        if params.name != "message":
            raise MCPError(INVALID_PARAMS, "the one event is `message`")
        asked = self.asked(params.arguments)
        with self.failing(partial(MCPError, INTERNAL_ERROR)):  # an error that passes: exarch asks again
            if params.cursor is None:
                async with asyncio.timeout(HOLD):
                    found, cursor = [], await self.newest(asked)
            else:
                most = max(1, min(params.maxEvents, 10))
                found, cursor = await self.look(asked, int(params.cursor), most)
        return {"events": [event(asked, message) for message in found], "cursor": str(cursor), "nextPollMs": 1000}

    @cached_property
    def server(self) -> MCPServer:
        """The MCP server, to which the service adds its tools."""
        name = f"{self.service.lower()}-chat"
        listed = MethodBinding("events/list", RequestParams, self.listed)
        events = Events(listed, MethodBinding("events/poll", PollParams, self.poll))
        return MCPServer(name, extensions=[events], log_level="WARNING")

    def serving(self) -> uvicorn.Server:
        """The server over HTTP on CHAT_PORT of this computer, for who holds the token."""
        inner = self.server.streamable_http_app()
        bearer = b"Bearer " + self.token

        async def guarded(scope: dict, receive: Callable, send: Callable) -> None:
            given = dict(scope.get("headers", [])).get(b"authorization", b"")
            if scope["type"] == "lifespan" or hmac.compare_digest(given, bearer):
                await inner(scope, receive, send)
            else:
                await send({"type": "http.response.start", "status": 401, "headers": []})
                await send({"type": "http.response.body", "body": b"a wrong token, or none"})

        port = int(os.environ["CHAT_PORT"])
        return uvicorn.Server(uvicorn.Config(guarded, host="127.0.0.1", port=port, ws="none", log_level="warning"))
