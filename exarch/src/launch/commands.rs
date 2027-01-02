//! The subcommands, which act and end without a launch.

use super::{no_servers, to_allow, watch};
use crate::cli::{self, Command};
use crate::mcp::Address;
use crate::product::{Product, Shells};
use crate::provider::credential::CredentialStore;
use crate::provider::identity::{self, Login};
use crate::provider::oauth;
use crate::window::{self, attach::Machine};
use crate::{app, place, tui};
use ral_core::path::shown;
use std::path::Path;

pub(super) fn run(product: &Product, command: Command) -> Result<(), String> {
    match command {
        Command::Login {
            service,
            account,
            device_auth,
        } => login(product, &service, account, device_auth),
        Command::Logout { account, all } => logout(product, account, all),
        Command::Accounts => accounts(product),
        Command::Export {
            exarchate,
            agent,
            out,
        } => export(&exarchate, agent.as_deref(), out.as_deref()),
        Command::Place { restrict, task } => place::serve(&restrict, task),
        Command::Attach { exarchate, at, vi } => watch::attach(at, exarchate.as_deref(), vi),
        Command::List { at } => window::attach::list(at),
        Command::Dissolve { name } => dissolve(&name),
        Command::Window { exarchate } => window::attach::window(exarchate.as_deref()),
    }
}

/// Whether `name` is meant as an MCP server's address, which no service or account is.
fn is_address(name: &str) -> bool {
    let scheme = name
        .split_once(':')
        .map(|(scheme, _)| scheme.to_ascii_lowercase());
    matches!(scheme.as_deref(), Some("https" | "http"))
}

fn login(
    product: &Product,
    service: &str,
    account: Option<String>,
    device_auth: bool,
) -> Result<(), String> {
    if is_address(service) {
        if account.is_some() || device_auth {
            return Err("an MCP server's address stands alone: its token is asked for".into());
        }
        return save_token(product, &service.parse()?);
    }
    let service = Login::named(service)?;
    // A browser started here is not to have the keys.
    let _ = CredentialStore::resolve_and_scrub(None);
    oauth::login(service, account, device_auth)
}

/// Ask for the token of the server at `address`, having said where it will go, and keep it.
fn save_token(product: &Product, address: &Address) -> Result<(), String> {
    if matches!(product.shells, Shells::MachineOnly) {
        return Err(no_servers(product));
    }
    let account_store = product.account_store();
    account_store.save_mcp_token(address, || {
        ral_core::errln!(
            "The token will be sent to {}, and is stored in {}.",
            address.url().authority(),
            account_store.keychain.vault()
        );
        cli::read_secret("Token: ")
    })?;
    ral_core::errln!(
        "Saved the token for {address}. To have it used, a config file must allow the server: {}.",
        to_allow(address)
    );
    Ok(())
}

fn logout(product: &Product, account: Option<String>, all: bool) -> Result<(), String> {
    match account {
        Some(address) if is_address(&address) => {
            product
                .account_store()
                .forget_mcp_token(&address.parse()?)?;
            ral_core::errln!("exarch sends no saved token to {address} from now on.");
            Ok(())
        }
        account => oauth::logout(account, all),
    }
}

fn accounts(product: &Product) -> Result<(), String> {
    let accounts = oauth::accounts()?;
    for account in &accounts {
        ral_core::outln!("{}", identity::label(account, &accounts));
    }
    let servers = product.account_store().mcp_servers()?;
    for server in &servers {
        ral_core::outln!("{server}");
    }
    if accounts.is_empty() && servers.is_empty() {
        ral_core::errln!(
            "No accounts signed in and no MCP token saved. Run exarch login <service> \
             (openai-chatgpt, openai-codex, xai-grok), or exarch login ADDRESS for an MCP server."
        );
    }
    Ok(())
}

fn export(target: &Path, agent: Option<&str>, out: Option<&Path>) -> Result<(), String> {
    let managed = app::ExarchateDir::named(target)
        .map_err(|why| format!("could not open {} for export: {why}", shown(target)))?;
    tui::export_exarchate(&managed, agent, out)
}

fn dissolve(name: &str) -> Result<(), String> {
    let name = Machine::Here(app::EXARCH).chosen(Some(name))?;
    window::dissolve(app::EXARCH, &name).map(|(wrong, said)| ral_core::outln!("{wrong}{said}"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_address_is_known_by_its_scheme_in_any_case() {
        assert!(super::is_address("HTTPS://me:pass@host/"));
        for name in [
            "openai-codex",
            "me@example.test",
            "xai-grok:https://id.example/a",
        ] {
            assert!(!super::is_address(name), "{name}");
        }
    }
}
