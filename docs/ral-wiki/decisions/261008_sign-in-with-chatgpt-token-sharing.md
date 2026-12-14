---
status: active
verified_at_commit: 41a1ca7e
verified_at_date: 2026-12-13
anchors: [Login, Grant, SignIn, Method, methods, OAuthToken, Revocation, login_flow, build_oauth_client, list_login, shares_a_plan, UNWAITABLE]
---

# Sign in with ChatGPT token sharing

**`openai-chatgpt` speaks OpenAI's published token-sharing route for open-source apps, and `openai-codex` and `xai-grok` are separate, explicit sign-ins outside that policy and protocol.**

## Context

OpenAI publishes a token-sharing route for open-source apps and states that reuse of app-server auth by other services is not permitted. Imitating the Codex CLI (its client id, `originator`, user-agent, `chatgpt-account-id` and `openai-beta` headers, and requests to `chatgpt.com/backend-api`) has no standing; the published route does.

## Decision

- **One token-sharing route.** Only `openai-chatgpt` uses the issued dynamic client (OAuth at `auth.openai.com`), the stock Responses endpoint (`https://api.openai.com/v1/responses`) and a bearer without Codex-specific headers. `openai-codex` uses the Codex public client, the backend Responses endpoint, account, beta, originator and user-agent headers, a versioned model catalog and the `wham/usage` meter. `xai-grok` uses pi's xAI public client and genai's Xai adapter. **Public-client reuse is not issuer authorization for exarch**; OpenAI's stated restriction on other services reusing app-server auth remains a policy caveat.
- **Explicit methods.** `Login::{Chatgpt, Codex, Grok}` names the service; `methods` offers browser only for Chatgpt, browser or device for Codex, device only for Grok. `SignIn::New(login, method)` adds an account; `SignIn::Renew(token, method)` renews the selected identity and refuses a different returned account rather than replacing it.
- **Host id and issued clients.** `oauth.json` holds one host id (`urn:uuid:<v4>`, minted once, never user-identifying), used only by Chatgpt, whose grant retains its issued client id and ID token. Renewal presents that account's own client and `id_token_hint`.
- **The ID token is decoded, not verified.** It arrives from the issuer's token endpoint over TLS and names the account, nothing more. Chatgpt checks that `nonce` matches the attempt, `sub` is present (and equals the renewed account's), and `chatgpt.tokens.use.direct` was granted.
- **Route-specific allowance and tuning.** `openai-chatgpt` and `xai-grok` carry `Meter::Unpublished`; the token-sharing usage is in the user's ChatGPT settings. Its `subscription_sharing_usage_limit_exceeded` is unwaitable; Codex's `usage_limit_reached` is an allowance refusal with a reset, and `Meter::Codex` reads server-defined windows. Only `Service::shares_a_plan`, true for Chatgpt, removes sampling controls and the output cap; Codex and Grok keep full tuning and `max_tokens`.
- **Identity is not email.** Chatgpt and Grok key by the returned subject; no independent Chatgpt workspaces are promised unless subjects distinguish them. Codex keys by `base64url(sub):base64url(chatgpt_account_id)`, which distinguishes two people in one workspace and one person in two. The raw backend account id is kept separately for request headers. Workspace, plan and email only name an account, and service-qualified ids never alias.
- **One token sum and one store boundary.** `OAuthToken` owns the common fields; `Grant::{Chatgpt, Codex, Grok}` owns route-specific data; the flat stored entry names its service. An unknown service (including an unqualified `chatgpt`), a missing semantic credential or a mismatched key drops only that entry with a non-secret warning. Invalid JSON or structurally undecodable required fields make the whole store unreadable, and writers never overwrite an unreadable store. Writes are atomic and owner-private.

## Rejected

- Treating Codex or Grok as variants of the Chatgpt route: each has its own client, endpoint and identity rule.
- Verifying the ID token's signature: it names the account and grants nothing.
- A userinfo or email fallback for a Grok sign-in whose ID token has no subject: missing identity fails closed without saving.

## Consequences

- Each account has independent selection, refresh, renewal and logout.
- Codex logout is local only (`Revocation::LocalOnly`): the removed refresh credential may remain usable at the issuer. Chatgpt and Grok attempt issuer revocation (`Revocation::AtIssuer` on acceptance), which need not invalidate access tokens at once.
- Grok's ID-token subject and bearer compatibility with the Xai adapter's inference and model listing are unverified against the live issuer, so a Grok failure may need a different adapter, endpoint or listing path.
- genai's Responses adapter collapses a mid-stream `response.failed` to `Error::StreamParse(message)`, losing `error.code`; such a failure surfaces as `ProviderError::Terminal` with the message. The fix is upstream: surface it as `Error::ChatResponse { body }`, as the `error` event already is.
- Synod's window offers only the ChatGPT sign-in; other accounts are added through exarch.

## Where

`Login` and `Meter` in `exarch/src/provider/identity.rs`; `OAuthToken`, `Grant`, `SignIn`, `Method`, `methods`, `login_flow` and `Revocation` in `exarch/src/provider/oauth/mod.rs`; `build_oauth_client` in `exarch/src/provider/transport.rs`; `list_login` and `plan_models` in `exarch/src/provider/models.rs`; `UNWAITABLE` in `exarch/src/provider/reset.rs`. Design: [[design/providers|providers]]; failure handling: [[internals/provider-fault-recovery|provider-fault-recovery]].
