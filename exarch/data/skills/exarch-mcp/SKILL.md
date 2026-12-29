---
name: exarch-mcp
description: Connecting to an MCP server by its address, saving its token with `exarch login`, permitting calls to it, and an agent that stays in a chat. Use when the user wants a service such as an issue tracker, Zulip or Discord connected, or a call to a server is refused.
---

# MCP servers

## Connect one

1. The person types this, and enters the token when asked:

   ```sh
   exarch login https://mcp.example.com/mcp
   ```

2. For the token to be used, a `config.ral` must name the server, even where `net` is open. Propose this with `exarch-config`, keeping what the file holds:

   ```ral
   return [allow: [net: [`mcp 'https://mcp.example.com/mcp']]]
   ```

   In a `config.ral` this only adds: the network that you have stays.

3. List its tools, then call one (`explain mcp-list`, `explain mcp-call`):

   ```ral
   mcp-list 'https://mcp.example.com/mcp'
   mcp-call 'https://mcp.example.com/mcp' search [query: 'is:open']
   ```

`exarch logout ADDRESS` forgets a token.

## Addresses and tokens

- An address is `https`, or `http` at `127.0.0.1`, `[::1]` or `localhost`, with no user name, password or `#`.
- A token is sent to its own address alone, and never given to your shell. `exarch login` asks for it, or reads it from standard input.
- At an `http` address, whatever program has the port gets the token. So give a server there one that opens nothing else.
- A server that needs no token needs neither step 1 nor step 2 from a shell on this computer. One that answers 401 or 403 wants a token, or one with more rights.
- Redirects are not followed: use the address one leads to.
- A server that speaks over stdin and stdout is a command: run it instead.
- exarch speaks protocol revision 2026-07-28 only.

## Which servers may be called

A token is used only if a `config.ral` or an `--extend` file allows the server; a `--restrict` file does not count. A `` deny: [net: [`any]] `` in them, or the `confined` base, stops every MCP call. Under `dangerous`, every saved token is used.

From a container, another machine or a VM, only a server with a saved token can be called, and it must be allowed as above unless the base is `dangerous`.

## What a token permits

No grant bounds what a token does inside its server. Ask for the least: a token with narrow rights, and a narrower address (read-only, fewer tools) where the server has one.

In a helper's grant, a `grant` block or a `--restrict` file, `` allow: [net: [`mcp ADDRESS]] `` leaves that server and no other network.

## An agent that listens

You can start an agent that stays in a chat, or hears other events of a server, such as changes to an issue. It remembers what was said. `explain exarch-agents` has the call and its limits.

- The server must offer the events extension of the protocol, by polling.
- exarch's source has two such servers, for Zulip and Discord. The person sets one up by https://github.com/lambdabetaeta/ral/tree/main/chat-servers
- The agent has a tab, which shows what it hears. The person may type to it there. `/clear` makes it forget, and it goes on listening. `/close` ends it. `/branch` is refused.
- `/quit` interrupts it until the exarchate is resumed.
