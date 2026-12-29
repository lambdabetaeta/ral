"""Discord against a pretended service in the same process, asked over real HTTP."""

import asyncio
import os
import unittest
from concurrent.futures import ThreadPoolExecutor
from functools import partial
from types import SimpleNamespace
from unittest import mock

import discord

import asking

asking.configure("111, 222")

import chat  # noqa: E402
import discord_chat  # noqa: E402

ASKERS = ThreadPoolExecutor(32)  # twenty held looks, and the tools beside them

BOT, ALICE, NAMESAKE = (
    {"id": str(number), "username": name, "discriminator": "0", "avatar": None}
    for number, name in ((1, "agent"), (2, "Alice"), (3, "agent"))
)
# Real discord.py objects are made of the pretended service's JSON.
STATE = discord_chat.bot._connection


class Channel(discord.abc.Messageable):
    """A channel's REST endpoint in memory, read through discord.py's own `history`."""

    def __init__(self, number: int) -> None:
        self.id, self.messages, self.failure, self.delay, self.reads = number, [], None, 0.0, 0
        self._state = SimpleNamespace(http=self, create_message=STATE.create_message)

    async def _get_channel(self):
        return self

    async def logs_from(self, _channel, limit, before=None, after=None, around=None):
        await asyncio.sleep(self.delay)
        if self.failure:
            raise self.failure
        # Counted with nothing awaited after it, so that a test which saw it writes behind this page.
        self.reads += 1
        kept = [m for m in self.messages if int(m["id"]) > (after or 0) and (not before or int(m["id"]) < before)]
        # Discord answers newest first.
        return (kept[-limit:] if after is None else kept[:limit])[::-1]

    def write(self, author=ALICE, text="hi", mentions=(BOT,), kind=0, **more):
        data = {"id": str(1000 + len(self.messages)), "channel_id": str(self.id), "author": author, "type": kind,
                "content": text, "mentions": list(mentions), "attachments": [], "embeds": [], "pinned": False,
                "edited_timestamp": None, "mention_everyone": False, "tts": False} | more  # fmt: skip
        self.messages.append(data)
        return STATE.create_message(channel=self, data=data)

    async def send(self, text: str):
        await asyncio.sleep(self.delay)
        if self.failure:
            raise self.failure
        return self.write(BOT, text, mentions=())


class Client:
    def __init__(self) -> None:
        self.user, self.ready = STATE.create_user(BOT), asyncio.Event()
        self.channels = {number: Channel(number) for number in (111, 222, 333)}
        self.ready.set()

    async def wait_until_ready(self) -> None:
        await self.ready.wait()

    def get_channel(self, number: int):
        return self.channels.get(number)


def failure(kind: type, status: int) -> Exception:
    return kind(SimpleNamespace(status=status, reason="made up"), "made up")


class ChatTest(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self) -> None:
        self.real = discord_chat.bot, chat.HOLD
        discord_chat.bot, chat.HOLD = Client(), 0.5
        self.channel = discord_chat.bot.channels[111]
        discord_chat.bells.update({key: asyncio.Event() for key in discord_chat.bells})
        # A session manager serves once, so each test has its own app.
        self.serving = discord_chat.DISCORD.serving()
        self.task = asyncio.create_task(self.serving.serve())
        while not self.serving.started:
            await asyncio.sleep(0.01)
        self.port = self.serving.servers[0].sockets[0].getsockname()[1]

    async def asyncTearDown(self) -> None:
        self.serving.should_exit = True
        await self.task
        discord_chat.bot, chat.HOLD = self.real

    async def ask(self, method: str, params: dict):
        work = partial(asking.ask, self.port, method, params)
        return await asyncio.get_running_loop().run_in_executor(ASKERS, work)

    async def poll(self, cursor: str | None, channel: str = "111", every: object = None, **more):
        arguments = {"channel": channel} | ({} if every is None else {"every_message": every})
        params = {"name": "message", "arguments": arguments, "cursor": cursor, "maxEvents": 10} | more
        status, reply = await self.ask("events/poll", params)
        return reply.get("result") or (status, reply["error"]["code"])

    async def call(self, tool: str, **arguments):
        return await self.ask("tools/call", {"name": tool, "arguments": arguments})

    async def held(self, reads: int = 1) -> None:
        while self.channel.reads < reads:
            await asyncio.sleep(0.01)

    def ids(self, polled: dict) -> list[int]:
        return [int(one["eventId"]) for one in polled["events"]]

    async def test_twenty_held_looks_answer_a_mention_and_hold_up_no_tool(self) -> None:
        chat.HOLD = 20
        first = await self.poll(None)
        self.assertEqual((first["events"], first["cursor"]), ([], "0"))
        looks = [asyncio.create_task(self.poll("0")) for _ in range(20)]
        await self.held(21)
        async with asyncio.timeout(5):
            for tool, more, told in (("send", {"text": "mine"}, "sent as"), ("read", {}, "mine")):
                _, reply = await self.call(tool, channel="111", **more)
                self.assertIn(told, reply["result"]["content"][0]["text"])
            await discord_chat.on_message(self.channel.write())
            for polled in await asyncio.gather(*looks):
                self.assertEqual((self.ids(polled), polled["cursor"]), ([1001], "1001"))
                self.assertIn("`read`", polled["events"][0]["data"]["note"])

    async def test_what_counts(self) -> None:
        self.channel.write(text="x" * 700)
        self.channel.write(kind=19)  # a reply with its ping
        self.channel.write(kind=19, mentions=())  # and without
        self.channel.write(mentions=(), mention_roles=["55"], mention_everyone=True)
        self.channel.write(mentions=(ALICE,))
        self.channel.write(BOT)  # itself: mentioned, then replying to itself
        self.channel.write(BOT, kind=19)
        self.channel.write(kind=7)  # a system message
        self.channel.write(NAMESAKE)
        polled = await self.poll("0")
        self.assertEqual((self.ids(polled), polled["cursor"]), ([1000, 1001, 1008], "1008"))
        self.assertTrue(polled["events"][0]["data"]["cut"])
        every = await self.poll("0", every=True)
        self.assertEqual(self.ids(every), [1000, 1001, 1002, 1003, 1004, 1008])
        self.assertNotIn("note", every["events"][0]["data"])

    async def test_a_long_run_that_does_not_count_is_passed_over(self) -> None:
        chat.HOLD = 20
        for _ in range(250):
            self.channel.write(mentions=())
        self.channel.write()
        async with asyncio.timeout(5):
            polled = await self.poll("0")
        self.assertEqual((self.ids(polled), polled["cursor"], self.channel.reads), ([1250], "1250", 3))

    async def test_a_busy_channel_does_not_end_or_drive_a_look(self) -> None:
        clock = asyncio.get_running_loop().time
        start, look = clock(), asyncio.create_task(self.poll("0"))
        await self.held()
        for _ in range(30):
            await discord_chat.on_message(self.channel.write(mentions=()))
        polled = await look
        self.assertGreaterEqual(clock() - start, chat.HOLD)
        self.assertEqual((polled["events"], polled["cursor"], self.channel.reads), ([], "0", 1))
        self.assertEqual((await self.poll("0"))["cursor"], "1029")

    async def test_a_new_session_wakes_the_looks(self) -> None:
        chat.HOLD = 20
        look = asyncio.create_task(self.poll("0"))
        await self.held()
        self.channel.write()
        async with asyncio.timeout(5):
            await discord_chat.on_ready()
            self.assertEqual(self.ids(await look), [1000])

    async def test_no_other_channel(self) -> None:
        for strange in ("333", "0111", "111 ", "", "general", "１１１"):
            self.assertEqual(await self.poll("0", strange), (400, -32602))
            self.assertEqual(await self.poll(None, strange), (400, -32602))
            for tool, more in (("send", {"text": "no"}), ("read", {})):
                _, reply = await self.call(tool, channel=strange, **more)
                self.assertEqual(reply["error"]["code"], -32602, (tool, strange))
        elsewhere = discord_chat.bot.channels[333]
        self.assertFalse(elsewhere.messages or elsewhere.reads)

    async def test_what_discord_does_wrong_is_not_final(self) -> None:
        for wrong in (failure(discord.DiscordServerError, 503), failure(discord.Forbidden, 403),
                      failure(discord.NotFound, 404), discord.RateLimited(90), OSError("unreachable")):  # fmt: skip
            self.channel.failure = wrong
            for cursor in (None, "0"):
                status, code = await self.poll(cursor)
                self.assertEqual(code, -32603, wrong)
                self.assertNotIn(status, (401, 403, 404))
            _, reply = await self.call("send", channel="111", text="x")
            told = "Discord failed" if isinstance(wrong, discord.DiscordException) else "may have been sent"
            self.assertIn(told, reply["result"]["content"][0]["text"])
        self.channel.failure = None
        self.channel.write()
        self.assertEqual(self.ids(await self.poll("0")), [1000])

    async def test_a_slow_or_absent_discord_is_left_in_time_and_not_cancelled(self) -> None:
        self.channel.delay = 1.0
        async with asyncio.timeout(3):
            self.assertEqual((await self.poll("0"))[1], -32603)
            _, reply = await self.call("send", channel="111", text="late")
        self.assertIn("may have been sent", reply["result"]["content"][0]["text"])
        await asyncio.gather(*discord_chat.running)
        self.assertEqual([m["content"] for m in self.channel.messages], ["late"])
        discord_chat.bot.ready.clear()
        async with asyncio.timeout(3):
            self.assertEqual((await self.poll("0"))[1], -32603)

    async def test_read_pages_backwards(self) -> None:
        for number in range(5):
            self.channel.write(text=f"m{number}")
        _, reply = await self.call("read", channel="111", before="1003", count=2)
        lines = reply["result"]["content"][0]["text"].splitlines()
        self.assertEqual([line.split(": ")[1] for line in lines], ["'m1'", "'m2'"])


class SettingsTest(unittest.TestCase):
    def test_the_client_is_set_up_as_meant(self) -> None:
        self.assertIs(discord_chat.bot.on_message, discord_chat.on_message)
        self.assertIs(discord_chat.bot.on_ready, discord_chat.on_ready)
        self.assertEqual(discord_chat.bot.allowed_mentions.to_dict(), {"parse": ["users"]})
        self.assertFalse(discord_chat.bot.intents.message_content)

    def test_a_failed_start_is_one_plain_line(self) -> None:
        os.environ |= {"CHAT_KEY_FILE": os.path.join(asking.FOLDER.name, "token"), "CHAT_PORT": "0"}
        real, discord_chat.bot = discord_chat.bot, discord.Client(intents=discord_chat.bot.intents)
        self.addCleanup(setattr, discord_chat, "bot", real)
        for wrong, says in ((discord.LoginFailure(), "CHAT_KEY_FILE"), (OSError("unreachable"), "check the network")):
            discord_chat.bot.login = mock.AsyncMock(side_effect=wrong)
            with self.assertRaisesRegex(SystemExit, says):
                asyncio.run(discord_chat.main())


if __name__ == "__main__":
    unittest.main()
