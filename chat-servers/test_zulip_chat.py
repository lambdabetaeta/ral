"""Zulip against a pretended service on this computer, and with it what both servers share."""

import base64
import json
import os
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from concurrent.futures import ThreadPoolExecutor
from functools import partial
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qsl, urlsplit

import asking

HERE = Path(__file__).parent
BOT, STRANGER, PLACE = 1, 2, {"channel": "ral", "topic": "deploys"}
MENTIONS = {
    "@**Bot**": '<span class="user-mention" data-user-id="1">@Bot</span>',
    "@_**Bot**": '<span class="user-mention silent" data-user-id="1">Bot</span>',
    "@*team*": '<span class="user-group-mention" data-user-group-id="1">@team</span>',
    "@**all**": '<span class="user-mention channel-wildcard-mention" data-user-id="*">@all</span>',
    "@**topic**": '<span class="topic-mention">@topic</span>',
}


# Run in a process of its own: what the client is made of, and every file that was opened.
PROBE = """
import json, sys
opened = []
sys.addaudithook(lambda event, args: event == "open" and opened.append(str(args[0])))
sys.path.insert(0, sys.argv[1])
import zulip_chat
client = zulip_chat.connect()
zulip_chat.myself()
made = [client.base_url, client.email, client.api_key, client.tls_verification, client.client_cert]
print(json.dumps([made, opened]))
"""


class Zulip(ThreadingHTTPServer):
    """The few endpoints that are used, over one topic."""

    daemon_threads = True
    request_queue_size = 64  # twenty looks connect at once

    def __init__(self):
        super().__init__(("127.0.0.1", 0), Handler)
        self.messages, self.asked, self.keys, self.sent = [], [], set(), []
        self.news, self.failure = threading.Condition(), None
        self.still, self.moving = set(), threading.Event()  # the paths that are not answered until it moves

    def say(self, text, sender=STRANGER, count=1):
        with self.news:
            for _ in range(count):
                number = 100 + len(self.messages)
                self.messages.append(
                    {
                        "id": number,
                        "sender_id": sender,
                        "sender_full_name": f"User {sender}",
                        "content": text,
                        "timestamp": 1_800_000_000,
                        "type": "stream",
                    }
                )
            self.news.notify_all()
        return number

    def answer(self, path, method, ask):
        if path == "server_settings":
            return {"zulip_version": "12.0", "zulip_feature_level": 500}
        if path == "users/me":
            return {"user_id": BOT, "is_bot": True}
        if path == "register":
            return {"queue_id": "q", "last_event_id": len(self.messages)}
        if path == "events" and method == "GET":
            with self.news:
                seen = int(ask["last_event_id"])
                self.news.wait_for(lambda: len(self.messages) > seen, timeout=5)
                new = range(seen + 1, len(self.messages) + 1)
                return {"events": [{"type": "message", "id": n, "message": self.messages[n - 1]} for n in new]}
        if path == "messages" and method == "POST":
            self.sent.append(ask)
            return {"id": 9}
        if path == "messages":
            found = self.messages
            if ask["anchor"] != "newest":
                anchor = int(ask["anchor"])
                after = int(ask["num_after"])
                found = [m for m in found if (m["id"] > anchor if after else m["id"] < anchor)]
                found = found[:after] if after else found[-int(ask["num_before"]) :]
            else:
                found = found[-int(ask["num_before"]) :]
            if ask["apply_markdown"] == "true":
                found = [m | {"content": render(m["content"])} for m in found]
            return {"messages": found}
        return {}


def render(text):
    for written, rendered in MENTIONS.items():
        text = text.replace(written, rendered)
    return f"<p>{text}</p>"


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        url = urlsplit(self.path)
        length = int(self.headers.get("Content-Length") or 0)
        ask = dict(parse_qsl(url.query or self.rfile.read(length).decode()))
        path = url.path.removeprefix("/api/v1/")
        zulip = self.server
        zulip.asked.append((self.command, path))
        zulip.keys.add(self.headers.get("Authorization"))
        if path in zulip.still:
            zulip.moving.wait(5)
        if zulip.failure == "gone" and path != "server_settings":
            self.close_connection = True
            return
        status, reply = 200, {"result": "success"} | zulip.answer(path, self.command, ask)
        if zulip.failure and path != "server_settings":
            status, reply = zulip.failure[0], {"result": "error", "msg": zulip.failure[1]}
        body = json.dumps(reply).encode()
        try:
            self.send_response(status)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        except OSError:
            pass  # the server under test gave up waiting

    do_POST = do_DELETE = do_GET

    def log_message(self, *_):
        pass


def setUpModule():
    global chat, zulip_chat, PORT, ENVIRONMENT, zulip
    root = Path(asking.FOLDER.name)
    zulip = Zulip()
    threading.Thread(target=zulip.serve_forever, daemon=True).start()
    (root / "rc").write_text(f"[api]\nemail=bot@example.org\nkey=made-up\nsite=http://127.0.0.1:{zulip.server_port}\n")
    asking.configure("ral,7")
    os.environ.update(CHAT_KEY_FILE=str(root / "rc"), NO_PROXY="127.0.0.1", HOME=str(root))
    ENVIRONMENT = dict(os.environ)
    import chat
    import zulip_chat

    web = zulip_chat.ZULIP.serving()
    threading.Thread(target=web.run, daemon=True).start()
    while not web.started:
        time.sleep(0.01)
    PORT = web.servers[0].sockets[0].getsockname()[1]


def tearDownModule():
    zulip.shutdown()


def ask(method, params=None, token=asking.TOKEN):
    return asking.ask(PORT, method, params or {}, token)


def poll(cursor="0", arguments=PLACE, most=10, name="message"):
    params = {"name": name, "arguments": arguments, "cursor": cursor, "maxEvents": most}
    return ask("events/poll", params)


def events(cursor="0", **arguments):
    result = poll(cursor, PLACE | arguments)[1]["result"]
    return [int(event["eventId"]) for event in result["events"]], result["cursor"]


def call(tool, **arguments):
    return ask("tools/call", {"name": tool, "arguments": arguments})[1]


class Tests(unittest.TestCase):
    def setUp(self):
        zulip.messages.clear()
        zulip.failure, zulip.still = None, set()
        zulip.moving.clear()
        self.addCleanup(zulip.moving.set)
        chat.HOLD, zulip_chat.PAUSE, zulip_chat.PAGE = 1.0, 0.05, 100

    def later(self, *said, after=0.3):
        timer = threading.Timer(after, zulip.say, said)
        timer.start()
        self.addCleanup(timer.join)

    def timed(self, work):
        start = time.monotonic()
        return work(), time.monotonic() - start

    def test_listing(self):
        has = ask("server/discover")[1]["result"]["capabilities"]
        self.assertIn("io.modelcontextprotocol/events", has["extensions"])
        message = ask("events/list")[1]["result"]["events"][0]
        self.assertEqual(set(message["inputSchema"]["properties"]), {"channel", "topic", "every_message"})
        self.assertEqual({tool["name"] for tool in ask("tools/list")[1]["result"]["tools"]}, {"send", "read"})

    def test_a_look_holds_and_answers_a_mention(self):
        chat.HOLD = 3.0
        self.later("@**Bot** hello")
        (ids, cursor), took = self.timed(events)
        self.assertEqual((ids, cursor), ([100], "100"))
        self.assertTrue(0.3 <= took < 1.5, took)
        data = poll()[1]["result"]["events"][0]["data"]
        self.assertEqual((data["text"], data["cut"]), ("@**Bot** hello", False))
        self.assertIn("read", data["note"])
        self.assertEqual((data["id"], data["from_id"], data["from"], data["topic"]), ("100", "2", "User 2", "deploys"))

    def test_only_a_mention_by_name_counts(self):
        for text in ["plain", "@_**Bot** silent", "@*team*", "@**all**", "@**topic**"]:
            last = zulip.say(text)
        self.assertEqual(events(), ([], str(last)))
        named = zulip.say("@**all** and @**Bot**")
        self.assertEqual(events(str(last)), ([named], str(named)))
        data = poll(arguments=PLACE | {"every_message": True})[1]["result"]["events"][0]["data"]
        self.assertNotIn("note", data)

    def test_its_own_words_never_count(self):
        zulip.say("@**Bot** me", BOT, 5)
        last = zulip.say("```quote\n@**Bot**\n```", BOT)
        for every in (False, True):
            self.assertEqual(events(every_message=every), ([], str(last)))
        zulip.say("own @**Bot**", BOT, 20)
        theirs = zulip.say("@**Bot**")
        (found, took) = self.timed(events)
        self.assertEqual(found, ([theirs], str(theirs)))
        self.assertLess(took, 0.5)

    def test_a_long_run_is_neither_skipped_nor_stalls(self):
        zulip.say("noise", count=150)
        zulip.say("@**Bot** me", BOT, 100)
        theirs = zulip.say("@**Bot**")
        for every, found in [(False, [theirs]), (True, list(range(100, 110)))]:
            (ids, _), took = self.timed(partial(events, every_message=every))
            self.assertEqual(ids, found)
            self.assertLess(took, 0.5)

    def test_a_message_that_appears_late_pushes_none_out(self):
        zulip_chat.PAGE = 2
        zulip.say("noise")
        late = {**zulip.messages[0], "id": 101}
        zulip.messages.append({**late, "id": 102, "content": "@**Bot**"})
        true_answer = zulip.answer

        def answer(path, method, ask):
            reply = true_answer(path, method, ask)
            if ask.get("apply_markdown") == "true" and late not in zulip.messages:
                zulip.messages.insert(1, late)
            return reply

        zulip.answer = answer
        self.addCleanup(delattr, zulip, "answer")
        self.assertEqual(events(), ([102], "102"))

    def test_ten_then_two(self):
        zulip.say("@**Bot**", count=12)
        zulip.say("noise")
        self.assertEqual(events(), (list(range(100, 110)), "109"))
        self.assertEqual(events("109"), ([110, 111], "112"))
        self.assertEqual(len(poll(most=99)[1]["result"]["events"]), 10)
        self.assertEqual(events("5000"), ([], "5000"))

    def test_a_busy_topic_is_one_look_of_few_requests(self):
        zulip_chat.PAUSE = 0.25
        for number in range(30):
            self.later("noise", after=number / 30)
        zulip.asked.clear()
        (ids, cursor), took = self.timed(events)
        self.assertEqual(ids, [])
        self.assertGreater(int(cursor), 100)
        self.assertTrue(1.0 <= took < 2.0, took)
        self.assertLessEqual(len(zulip.asked), 14, zulip.asked)

    def test_a_cursor_before_anything_is_written(self):
        self.assertEqual(events(None), ([], "0"))
        self.later("@**Bot** first")
        self.assertEqual(events(), ([100], "100"))

    def test_two_looks_at_one_topic(self):
        with ThreadPoolExecutor() as threads:
            looks = [threads.submit(events) for _ in range(2)]
            self.later("@**Bot**")
            self.assertEqual([look.result()[0] for look in looks], [[100], [100]])

    def test_twenty_looks_keep_no_tool_waiting(self):
        chat.HOLD = 3.0
        with ThreadPoolExecutor(20) as threads:
            looks = [threads.submit(events) for _ in range(20)]
            time.sleep(0.5)
            for tool, more in [("send", {"text": "hi"}), ("read", {})]:
                reply, took = self.timed(partial(call, tool, **PLACE, **more))
                self.assertFalse(reply["result"]["isError"], reply)
                self.assertLess(took, 0.5)
            self.assertFalse(any(look.done() for look in looks))
            self.assertEqual({look.result()[1] for look in looks}, {"0"})

    def test_trouble_at_zulip_is_never_final(self):
        tools = [("send", {"text": "hi"}), ("read", {})]
        failures = [(500, "oh"), (503, "away"), (429, "rate limit"), (401, "bad key"), (400, "queue expired"), "gone"]
        for failure in failures:
            zulip.failure = failure
            says = "Connection aborted" if failure == "gone" else failure[1]
            (status, reply), took = self.timed(poll)
            self.assertEqual((status, reply["error"]["code"]), (200, -32603), reply)
            self.assertIn(says, reply["error"]["message"])
            self.assertLess(took, 1.0, "the client library slept")
            for tool, more in tools:
                result = call(tool, **PLACE, **more)["result"]
                self.assertTrue(result["isError"], result)
                told = result["content"][0]["text"]
                self.assertIn(says, told)
                self.assertEqual("may have been sent" in told, (tool, failure) == ("send", "gone"), told)
        zulip.failure = None
        zulip.say("@**Bot** back")
        self.assertEqual(events()[0], [100])

    def test_a_look_ends_whatever_zulip_does(self):
        zulip.still = {"events"}  # after the first page: an empty look
        (ids, _), took = self.timed(events)
        self.assertEqual(ids, [])
        self.assertLess(took, 1.5)
        zulip.still = {"register", "messages"}  # before it: a failure that passes
        for cursor in ("0", None):
            (status, reply), took = self.timed(partial(poll, cursor))
            self.assertEqual((status, reply["error"]["code"]), (200, -32603), reply)
            self.assertLess(took, 1.5)

    def test_wrong_arguments_and_strange_channels_are_final(self):
        for arguments in [
            {},
            PLACE | {"channel": "other"},
            PLACE | {"channel": "RAL"},
            PLACE | {"channel": ""},
            PLACE | {"channel": "101"},
            PLACE | {"channel": 7},
            PLACE | {"topic": ""},
            PLACE | {"topic": "(no topic)"},
            PLACE | {"topic": "deploys "},
            PLACE | {"topic": "x" * 61},
            PLACE | {"every_message": "yes"},
            PLACE | {"every_message": 1},
            PLACE | {"sender": "x"},
        ]:
            status, reply = poll(arguments=arguments)
            self.assertEqual((status, reply["error"]["code"]), (400, -32602), reply)
        for _, reply in [poll(cursor="x"), poll(name="other")]:
            self.assertEqual(reply["error"]["code"], -32602, reply)
        zulip.asked.clear()
        reply = call("send", channel="ral", topic="", text="hi")
        self.assertEqual(reply["error"]["code"], -32602, reply)
        for channel in ["other", "Ral", "", "101"]:
            for tool, more in [("send", {"text": "hi"}), ("read", {})]:
                reply = call(tool, channel=channel, topic="deploys", **more)
                self.assertEqual(reply["error"]["code"], -32602, reply)
        self.assertEqual(zulip.asked, [])

    def test_send_and_read(self):
        zulip.sent.clear()
        self.assertEqual(
            call("send", channel="7", topic="t", text="hi")["result"]["content"][0]["text"], "sent as message 9"
        )
        self.assertEqual(zulip.sent[0]["to"], '["7"]')
        long = call("send", **PLACE, text="x" * 10_001)["error"]
        self.assertIn("send it in parts", long["message"])
        zulip.say("one\nline")
        zulip.say("two", BOT)
        lines = ["100 2027-01-15 08:00Z 'User 2' (2): 'one\\nline'", "101 2027-01-15 08:00Z 'User 1' (1): 'two'"]
        for more, shown in [({}, lines), ({"before": 101}, lines[:1])]:
            self.assertEqual(call("read", **PLACE, **more)["result"]["content"][0]["text"], "\n".join(shown))

    def test_the_key_comes_from_the_named_file_alone(self):
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            rc = f"[api]\nemail=given@example.org\nkey=given\nsite=http://127.0.0.1:{zulip.server_port}\n"
            (root / "key").write_text(rc)
            planted = {
                "EMAIL": "p@example.org",
                "API_KEY": "planted",
                "SITE": "http://planted.invalid",
                "CONFIG": str(root / ".zuliprc"),
                "CONFIG_FILE": str(root / ".zuliprc"),
                "RC_PATH": str(root / ".zuliprc"),
                "ALLOW_INSECURE": "true",
                "CERT": str(root / "key"),
                "CERT_KEY": str(root / "key"),
                "CERT_BUNDLE": str(root / "key"),
            }
            (root / ".zuliprc").write_text("[api]\nemail=p@example.org\nkey=planted\nsite=http://planted.invalid\n")
            (root / ".env").write_text("".join(f"ZULIP_{name}={value}\n" for name, value in planted.items()))
            environment = ENVIRONMENT | {f"ZULIP_{name}": value for name, value in planted.items()}
            environment |= {"CHAT_KEY_FILE": str(root / "key"), "HOME": str(root)}
            done = subprocess.run(
                [sys.executable, "-B", "-c", PROBE, str(HERE)],
                cwd=root,
                env=environment,
                capture_output=True,
                text=True,
                timeout=30,
            )
        self.assertEqual(done.returncode, 0, done.stderr)
        client, opened = json.loads(done.stdout)
        self.assertEqual(
            client, [f"http://127.0.0.1:{zulip.server_port}/api/", "given@example.org", "given", True, None]
        )
        self.assertEqual([path for path in opened if path.endswith((".env", "zuliprc", "key"))], [str(root / "key")])
        self.assertIn("Basic " + base64.b64encode(b"given@example.org:given").decode(), zulip.keys)

    def test_the_token(self):
        for token in (None, "wrong", asking.TOKEN[:-1], asking.TOKEN + "2"):
            self.assertEqual(ask("events/list", token=token)[0], 401)
        blank = Path(asking.FOLDER.name, "blank")
        for content, setting in [(b"", "CHAT_TOKEN_FILE"), (b" \n", "CHAT_CHANNELS")]:
            blank.write_bytes(content)
            environment = ENVIRONMENT | {setting: str(blank) if setting == "CHAT_TOKEN_FILE" else " , "}
            done = subprocess.run(
                [sys.executable, "-B", str(HERE / "zulip_chat.py")],
                env=environment,
                capture_output=True,
                text=True,
                timeout=30,
            )
            self.assertEqual(done.returncode, 1)
            self.assertIn("is empty" if setting == "CHAT_TOKEN_FILE" else "names no channel", done.stderr)


if __name__ == "__main__":
    unittest.main()
