# A saved token is sent only to its own address

**The token saved for an MCP server is read only for the address that it was saved for, which is `https`.**

## Why

The token is the person's right at that server. Another path, port or host may be somebody else's. An address has one spelling, so equal is equal as text, and the entry holds the address beside the token, so the two change as one. The entry's id is the address, which no service name can be, since none holds a colon. Redirects are not followed, for the same reason.

An address says who answers only where the server shows a certificate for it. At an `http` address on this computer whoever has the port answers, a program that an agent started too, so no token is saved for one.

## Where

- `Keychain::read` in `exarch/src/provider/keychain.rs` takes the id and the address, and refuses an entry that was saved for another; a provider's key is read by the same function. `AccountStore::mcp_token` (`exarch/src/account_store.rs`) gives the address as both, and `AccountStore::save_mcp_token` refuses an address that is not `https`.
- `Address` (`exarch/src/mcp/address.rs`) refuses every spelling but one; `ServiceName::declared` (`exarch/src/provider/identity.rs`) refuses a colon.
- `tls::client` (`exarch/src/provider/tls.rs`) follows no redirect, and `mcp::Server` (`exarch/src/mcp.rs`) sends the token with every request, to its own address.
- Pinned by `a_redirect_is_not_followed` in `exarch/src/mcp.rs`, and by `a_token_is_read_for_its_own_address_until_it_is_forgotten` and `a_saved_key_is_of_no_use_at_another_address` in `exarch/src/account_store.rs`.

## See also

[[design/mcp|mcp]], [[design/exarch-config-dir|exarch-config-dir]], [[invariants/a-provider-key-never-reaches-a-child|a-provider-key-never-reaches-a-child]].
