"""Zulip for agents: `message` events, and the tools `send` and `read`, for the channels in CHAT_CHANNELS."""

import asyncio
import os
import re
import time
from collections.abc import AsyncGenerator, Callable
from concurrent.futures import ThreadPoolExecutor
from contextlib import suppress
from datetime import UTC, datetime
from functools import cache, partial

import requests
import zulip
from mcp.server.mcpserver.exceptions import ToolError
from mcp.shared.exceptions import MCPError
from mcp_types import INVALID_PARAMS
from pydantic import field_validator

import chat

PAUSE = 2.0  # between two rounds of one look, as Zulip allows 200 requests a minute
PAGE = 1000  # messages looked at in one request, so that a long backlog stays within that
LOOKS = ThreadPoolExecutor(max_workers=64)  # a held look keeps its thread, and asyncio's own pool is small

KEY_FILE = os.environ["CHAT_KEY_FILE"]  # a zuliprc
# The Zulip client would let these override the key file.
for name in [name for name in os.environ if name.startswith("ZULIP")]:
    del os.environ[name]


class Place(chat.Arguments):
    """A topic of a channel."""

    topic: str

    @field_validator("topic")
    @classmethod
    def as_zulip_reads_it(cls, topic: str) -> str:
        """Refuse a topic that Zulip would take for another."""
        if topic in ("", "(no topic)") or topic != topic.strip() or len(topic) > 60:
            raise ValueError("a topic has a name, of at most 60 characters and no space at either end")
        return topic


class Refused(Exception):
    """Zulip answered, and said no."""


@cache
def connect() -> zulip.Client:
    """The one client; it neither retries nor sleeps."""
    return zulip.Client(config_file=KEY_FILE, retry_on_errors=False)


def checked(reply: dict) -> dict:
    """The reply of Zulip, if it is a success."""
    if reply["result"] == "error":
        raise Refused(reply.get("msg"))
    if reply["result"] != "success":  # the client's word for a reply that is not Zulip's
        raise ConnectionError(f"HTTP {reply.get('status_code')}: {reply.get('msg')}")
    return reply


@cache
def myself() -> int:
    """The bot's own user id."""
    return checked(connect().get_profile())["user_id"]


def fetch(place: Place, **where: object) -> list[dict]:
    """Messages of one topic, as they were written unless `apply_markdown` is asked for."""
    narrow = [{"operator": "channel", "operand": place.channel}, {"operator": "topic", "operand": place.topic}]
    return checked(connect().get_messages({"narrow": narrow, "apply_markdown": False} | where))["messages"]


def shown(message: dict) -> chat.Message:
    """A message of Zulip."""
    at = datetime.fromtimestamp(message["timestamp"], UTC)
    return chat.Message(message["id"], at, message["sender_full_name"], message["sender_id"], message["content"])


def scan(place: Place, after: int) -> tuple[list[dict], int, bool]:
    """One page after `after`: what counts, the last id looked at, whether there may be more."""
    where = {"anchor": after, "include_anchor": False, "num_before": 0, "num_after": PAGE}
    page = fetch(place, apply_markdown=not place.every_message, **where)
    # Never its own words, whatever they say, so that no agent can wake itself.
    counted = [message for message in page if message["sender_id"] != myself()]
    if not place.every_message:
        # Only the rendered text tells a mention by name from a silent, group or wildcard one.
        mention = re.compile(rf'<span (?=[^>]*\bclass="user-mention")[^>]*\bdata-user-id="{myself()}"')
        ids = {message["id"] for message in counted if mention.search(message["content"])}
        counted = [message for message in fetch(place, **where) if message["id"] in ids] if ids else []
        if len(counted) < len(ids):  # the page has moved in between: read it again, or one would be passed over
            return [], after, True
    return counted, page[-1]["id"] if page else after, len(page) == PAGE


def news(queue: str, last: int, patience: float) -> int:
    """Wait for events in the queue; the id of the last one."""
    request = {"queue_id": queue, "last_event_id": last}
    with suppress(requests.ReadTimeout):  # nothing came
        reply = checked(connect().call_endpoint("events", "GET", request, timeout=patience))
        last = max([last, *(event["id"] for event in reply["events"])])
    return last


def apart[T](work: Callable[[], T]) -> asyncio.Future[T]:
    """Run `work` on a thread of the looks' own."""
    return asyncio.get_running_loop().run_in_executor(LOOKS, work)


async def pages(place: Place, after: int) -> AsyncGenerator[tuple[list[chat.Message], int]]:
    """The pages of a topic after `after`, then what an event queue of Zulip tells of."""
    until = time.monotonic() + chat.HOLD
    narrow = [["channel", place.channel], ["topic", place.topic]]
    # Registered before the first page is read, so that nothing falls between the two.
    # The first call makes the client, which asks Zulip for its settings: so on the thread too.
    queue = checked(await apart(lambda: connect().register(event_types=["message"], narrow=narrow)))
    last = queue["last_event_id"]
    try:
        while True:
            counted, after, more = await apart(partial(scan, place, after))
            yield [shown(message) for message in counted], after
            if not more:
                await asyncio.sleep(PAUSE)
                patience = max(until - time.monotonic(), 1)
                last = await apart(partial(news, queue["queue_id"], last, patience))
    finally:
        LOOKS.submit(connect().deregister, queue["queue_id"])  # if this fails, the queue expires by itself


async def newest(place: Place) -> int:
    """The id of the newest message."""
    found = await apart(partial(fetch, place, anchor="newest", num_before=1, num_after=0))
    return found[-1]["id"] if found else 0


ZULIP = chat.Chat("Zulip", Place, Refused, newest, pages)


@ZULIP.server.tool()
@ZULIP.failing(ToolError, lost="; it may have been sent")
def send(channel: str, topic: str, text: str) -> str:
    """Write `text` (Zulip markdown, at most 10,000 characters) in a topic."""
    place = ZULIP.asked({"channel": channel, "topic": topic})
    if len(text) > 10_000:  # Zulip would cut it, and say nothing
        raise MCPError(INVALID_PARAMS, f"not sent: {len(text)} characters, and Zulip keeps 10,000; send it in parts")
    # `to` is a list, as Zulip reads a bare "7" as a channel id.
    message = {"type": "stream", "to": [place.channel], "topic": place.topic, "content": text}
    return f"sent as message {checked(connect().send_message(message))['id']}"


@ZULIP.server.tool()
@ZULIP.failing(ToolError)
def read(channel: str, topic: str, before: int | None = None, count: int = 20) -> str:
    """The newest messages of a topic, whole (at most 50), or those before the message with id `before`."""
    place = ZULIP.asked({"channel": channel, "topic": topic})
    anchor, most = "newest" if before is None else before, max(1, min(count, 50))
    found = fetch(place, anchor=anchor, include_anchor=before is None, num_before=most, num_after=0)
    return chat.listing(map(shown, found))


if __name__ == "__main__":
    ZULIP.serving().run()
