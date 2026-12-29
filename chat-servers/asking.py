"""For the tests: the settings of a pretended start, and one request as exarch sends it."""

import http.client
import json
import os
import tempfile
from pathlib import Path
from typing import Any

FOLDER = tempfile.TemporaryDirectory()
TOKEN = "made-up-token"


def configure(channels: str) -> None:
    """Set what a server reads of its environment when it is imported."""
    token = Path(FOLDER.name, "token")
    token.write_text(TOKEN + "\n")
    os.environ.update(CHAT_CHANNELS=channels, CHAT_TOKEN_FILE=str(token), CHAT_PORT="0")


def ask(port: int, method: str, params: dict, token: str | None = TOKEN) -> tuple[int, Any]:
    """The HTTP status and the JSON-RPC message."""
    meta = {
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {"extensions": {"io.modelcontextprotocol/events": {}}},
        "io.modelcontextprotocol/clientInfo": {"name": "exarch", "version": "0"},
    }
    headers = {"content-type": "application/json", "accept": "application/json, text/event-stream"}
    headers |= {"mcp-protocol-version": "2026-07-28", "mcp-method": method}
    headers |= {"mcp-name": params["name"]} if "name" in params else {}
    headers |= {"authorization": f"Bearer {token}"} if token else {}
    body = {"jsonrpc": "2.0", "id": 1, "method": method, "params": params | {"_meta": meta}}
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=30)
    connection.request("POST", "/mcp", json.dumps(body), headers)
    response = connection.getresponse()
    text = response.read().decode()
    connection.close()
    if response.getheader("content-type", "").startswith("text/event-stream"):
        text = next(line[6:] for line in text.splitlines() if line.startswith("data: "))
    return response.status, json.loads(text) if text.startswith("{") else text
