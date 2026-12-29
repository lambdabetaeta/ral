"""Discord for agents: `message` events, and the tools `send` and `read`, for the channels in CHAT_CHANNELS."""

import asyncio
import re
from collections.abc import AsyncGenerator, Awaitable
from typing import Any

import discord
from mcp.server.mcpserver.exceptions import ToolError
from mcp.shared.exceptions import MCPError
from mcp_types import INVALID_PARAMS
from pydantic import Field

import chat

PAGE = 100  # Discord's largest

bot = discord.Client(
    # No message content: it is only read over REST, so the bot starts whether or not that is switched on.
    intents=discord.Intents(guilds=True, guild_messages=True),
    allowed_mentions=discord.AllowedMentions(everyone=False, users=True, roles=False, replied_user=False),
    # The least the library takes: a longer rate limit is an error, not a sleep.
    max_ratelimit_timeout=30.0,
)
# Requests to Discord that are under way, awaited or not.
running: set[asyncio.Future[Any]] = set()


class Place(chat.Arguments):
    """A channel."""

    channel: str = Field(description="the channel's id")


def counts(message: discord.Message, every: bool) -> bool:
    """Whether a message is an event. The bot's own never is, lest it answer itself for ever."""
    # `mentions` holds those pinged by name: a role, @everyone or @here puts nobody in it.
    return message.author != bot.user and not message.is_system() and (every or bot.user in message.mentions)


def ring(channel: str, every: bool) -> None:
    """Wake the looks of one kind at a channel."""
    if bell := bells.get((channel, every)):
        bells[channel, every] = asyncio.Event()
        bell.set()


@bot.event
async def on_message(message: discord.Message) -> None:
    """Wake the looks that the message may concern."""
    ring(str(message.channel.id), True)
    if bot.user in message.mentions:
        ring(str(message.channel.id), False)


@bot.event
async def on_ready() -> None:
    """Wake every look: a new session does not replay what was written during the cut."""
    for channel, every in list(bells):
        ring(channel, every)


def unhurried[T](work: Awaitable[T]) -> Awaitable[T]:
    """Await `work` without ever cancelling it."""
    # Cancelled in a global rate limit, discord.py holds back every later request for ever.
    task = asyncio.ensure_future(work)
    running.add(task)
    task.add_done_callback(running.discard)
    return asyncio.shield(task)


async def channel_of(place: Place) -> Any:
    """The channel of a place, once the bot is connected."""
    channel = place.channel
    await bot.wait_until_ready()
    where = bot.get_channel(int(channel)) or await unhurried(bot.fetch_channel(int(channel)))
    if not hasattr(where, "history"):
        raise MCPError(INVALID_PARAMS, f"channel {channel} holds no messages itself (a forum or a category)")
    # Without this permission Discord answers with no messages rather than an error.
    guild = getattr(where, "guild", None)
    if guild and guild.me and not where.permissions_for(guild.me).read_message_history:
        raise discord.ClientException(f"the bot lacks Read Message History in channel {channel}")
    return where


async def history(where: Any, **bounds: Any) -> list[discord.Message]:
    """One page of a channel's messages, oldest first."""

    async def page() -> list[discord.Message]:
        return [message async for message in where.history(**bounds)]

    return sorted(await unhurried(page()), key=lambda message: message.id)


def shown(message: discord.Message) -> chat.Message:
    """A message of Discord."""
    author = message.author
    return chat.Message(message.id, message.created_at, author.display_name, author.id, message.content)


async def newest(place: Place) -> int:
    """The id of the newest message."""
    found = await history(await channel_of(place), limit=1)
    return found[-1].id if found else 0


async def pages(place: Place, after: int) -> AsyncGenerator[tuple[list[chat.Message], int]]:
    """The pages of a channel after `after`, then what is written when the bell rings."""
    where = await channel_of(place)
    while True:
        # Taken before the read, so that nothing falls between it and the wait.
        bell = bells[place.channel, place.every_message]
        page = await history(where, after=discord.Object(after), limit=PAGE)
        after = page[-1].id if page else after
        yield [shown(message) for message in page if counts(message, place.every_message)], after
        if len(page) < PAGE:
            await bell.wait()


DISCORD = chat.Chat("Discord", Place, discord.DiscordException, newest, pages)
if not all(re.fullmatch("[1-9][0-9]{0,18}", channel) for channel in DISCORD.channels):
    raise SystemExit("CHAT_CHANNELS: give Discord channel ids (numbers), separated by commas")
# One for each channel and each `every_message`. Set and replaced, never cleared, so no look loses another's ring.
bells = {(channel, every): asyncio.Event() for channel in DISCORD.channels for every in (False, True)}


@DISCORD.server.tool()
async def send(channel: str, text: str) -> str:
    """Write `text` (Discord markdown, at most 2,000 characters; `<@id>` mentions a user) in a channel, by its id."""
    with DISCORD.failing(ToolError, lost="; it may have been sent"):
        async with asyncio.timeout(chat.HOLD):
            where = await channel_of(DISCORD.asked({"channel": channel}))
            message = await unhurried(where.send(text))
    return f"sent as message {message.id}"


@DISCORD.server.tool()
async def read(channel: str, before: int | None = None, count: int = 20) -> str:
    """The newest messages of a channel, whole (at most 50), or those before the message with id `before`."""
    edge = None if before is None else discord.Object(before)
    with DISCORD.failing(ToolError):
        async with asyncio.timeout(chat.HOLD):
            where = await channel_of(DISCORD.asked({"channel": channel}))
            found = await history(where, before=edge, limit=max(1, min(count, 50)))
    return chat.listing(map(shown, found))


async def main() -> None:
    """Log in, then serve until the connection to Discord ends or the server is stopped."""
    key = chat.secret("CHAT_KEY_FILE").decode()
    serving = DISCORD.serving()
    try:
        async with bot:
            # Before serving, so that a start that fails leaves nothing listening.
            await bot.login(key)
            connecting = asyncio.create_task(bot.connect())
            # A cancelled server would print a long trace, so it is asked to stop.
            connecting.add_done_callback(lambda _: setattr(serving, "should_exit", True))
            await serving.serve()
            await bot.close()
            await connecting
    except discord.LoginFailure:
        raise SystemExit("CHAT_KEY_FILE: Discord refuses this key; take the token of the bot anew") from None
    # Whatever it is: discord.py fails with an AttributeError when its first connection does.
    except Exception as why:
        advice = "check the network, then start the server again"
        raise SystemExit(f"Discord failed: {type(why).__name__}: {why}; {advice}") from None


if __name__ == "__main__":
    asyncio.run(main())
