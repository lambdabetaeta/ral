use super::{Process, no_servers, to_allow};
use crate::failure::McpFailure;
use crate::mcp::{Address, McpServers, McpToken};
use crate::policy;
use crate::product::Shells;
use ral_core::authority::grant::value::{Item, Server};
use std::{collections::BTreeSet, sync::Arc};

/// The MCP servers that a launch's agents are told of, and what gives the token of one.
pub(super) struct McpAccess {
    pub(super) servers: McpServers,
    pub(super) token: McpToken,
}

impl McpAccess {
    /// Which MCP servers shells may call: those that the config files as they now hold, what was
    /// `approved` of the folders given, and `--extend` name; and any under `dangerous`, of which
    /// those `saved` are told. None `offline`. Shells `away`, in a machine or at a place, call only
    /// those that have a token.
    pub(super) fn new(
        process: &Process,
        sandbox: &policy::Sandbox,
        approved: &[policy::CapabilityFile],
        away: bool,
        offline: bool,
    ) -> Self {
        let (product, account_store) = (process.product, process.account_store.clone());
        let (now, dangerous) = (account_store.clone(), sandbox.base == "dangerous");
        let saved = process.mcp_servers.clone();
        let typed = approved.iter().chain(sandbox.extend.as_deref());
        let typed: Vec<_> = typed.map(|read| read.grant.clone()).collect();
        // `None` offline, and `Some(None)` where any may be called.
        let named = move || {
            if offline || dangerous {
                return (!offline).then_some(None);
            }
            let held = now.stated().unwrap_or_default();
            let held = held.iter().map(|held| &held.says.grant);
            // What else denies it, the shell's own grant says.
            if held
                .clone()
                .any(|grant| grant.deny.net.iter().flatten().next().is_some())
            {
                return None;
            }
            let allowed = (held.chain(&typed))
                .flat_map(|grant| grant.allow.net.iter().flatten())
                .filter_map(|item| match item {
                    Item::One(Server::Mcp(address)) => address.parse().ok(),
                    Item::Any => None,
                });
            Some(Some(allowed.collect::<BTreeSet<Address>>()))
        };
        let named = Arc::new(named);
        let listed = Arc::new({
            let named = Arc::clone(&named);
            move || named().map_or_default(|named| named.unwrap_or_else(|| saved.clone()))
        });
        let refused = |why| Err(McpFailure::Refused(why));
        let token = move |address: &Address| {
            if matches!(product.shells, Shells::MachineOnly) {
                return refused(no_servers(product));
            }
            let Some(named) = named() else {
                return refused(
                    "this exarchate is offline, so its shells call no MCP server".into(),
                );
            };
            let saved = if named.is_none_or(|named| named.contains(address)) {
                account_store
                    .mcp_token(address)
                    .map_err(McpFailure::Unrun)?
            } else if (account_store.mcp_servers().map_err(McpFailure::Unrun)?).contains(address) {
                return refused(format!(
                    "{address} has a saved token, and no config file that this exarchate has allows the \
                     server, so nothing was sent: a person adds {}",
                    to_allow(address)
                ));
            } else {
                None
            };
            if away && saved.is_none() {
                return refused(format!(
                    "a shell in a machine or at a place calls only servers that a config file allows \
                     and a token is saved for: a person saves one with `exarch login {address}` \
                     and adds {}",
                    to_allow(address)
                ));
            }
            Ok(saved)
        };
        Self {
            servers: listed,
            token: Arc::new(token),
        }
    }
}
