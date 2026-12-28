# A provider is a service reached with an account

**A provider is a service reached with an account: availability follows from a credential being present, the selection is per-project state, cost is the service's billing alone, and configuration only declares unusual endpoints.** Nothing about a service or its models is written down twice; the one table of services and the live model listing are the sources.

## Identity is a product

- A *service* is where bytes go: endpoint, protocol adapter, billing, meter, hosted-search form and how it authenticates (key or sign-in). An *account* is who asks: an id, a credential and a handle.
- One service owns many accounts. A key-bearing service owns exactly one, named by the service; a sign-in service owns one per identity the issuer returns, never one per email.
- A declared endpoint is the same service row as a built-in one. Provenance is not a type, and behaviour that differs by service (routing, billing, metering) is a field of the row, never a comparison against its name.
- **An account id is rendered and compared, never parsed.** A service name holds no colon, so `service` and `service:issued` are injective, and every consumer (the saved selection, the model cache, the record, `--provider`) matches a rendering against the renderings of the accounts present. A declared name equal to a built-in is refused at load, because an account id is a service name.
- A handle is derived from one credential alone (the email, else the issued identity), so admitting an account needs no set. The name a person reads is computed against the accounts present and stored nowhere; a stored label cannot be reconciled when a sibling arrives. The session record holds a label only as the snapshot of what the account was called when the session began.

## Cost is billing alone

- The service's billing alone decides whether a turn costs money. A subscription turn reports tokens and never a cost.
- A metered turn whose price no catalog states is counted as unpriced, not as free. A total that holds one, or an attempt the provider never reported, is a lower bound: a terminal says so (`+ ?`, or `—` with no known part) and a headless result states no cost. A model the catalog lists at zero is free. A declared endpoint has no price at all, whatever its models are called: nobody but whoever runs it knows what it charges.
- A meter is a separate fact: whether the account publishes what is left of its allowance. A metered service may publish none (a declared local endpoint) and a flat-rate one may publish windows (Codex), so every service row states both.
- What a meter reads is one value, an `Allowance`: a quantity consumed against a bound, with a typed scope and reset. Warnings and the `/limits` card read that value and do no budget arithmetic of their own.

## Credentials

- **A built-in provider is available when its credential is present**: the conventional `NAME_API_KEY` variable, a key in the vault, or a signed-in account. No declaration is needed for it.
- **A declared endpoint's key is optional, a field of its service row, and nothing declares that it has none.** It takes the environment's key, else the vault's, else it is asked without one, so it is always available. Clearing its key, or saving an empty one, leaves it without. A request sent without a key and refused (401 or 403) says that the key is what is missing.
- **An account holds its credential, and every copy of the account shares it.** Each attempt asks the account for the credential it holds then, so a key saved, replaced or cleared reaches a running agent at its next request, a retry's included, as a renewed sign-in does. A built-in account whose key was cleared, or an account whose endpoint was removed, sends nothing: the request is refused with the remedy. An endpoint declared again under a removed one's name is a new account, which a running conversation on the old one does not adopt; a resumed one goes by the name.
- **The environment key outranks the vault key, and the vault key is kept beneath it.** A variable set for one run is the narrower act; the account screen shows both and which is in force.
- The vault is the computer's credential manager, reached by one entry per `(app, account id)`. **An entry is a key together with the address that the person was shown when saving it, one value,** so a key is read for no other address, whoever edits a declaration, fails to forget a key or writes with an old view of the services. One without its address, or with another, counts as none, and the person is told to type it again. A variable of the environment is named for the service, and goes where that is declared to be. Where no credential manager exists, an owner-only file beside the app's state holds the key, and the screen says where secrets actually land. A blank or control-bearing key reads as no key on every route.
- Keys from the environment are read once, single-threaded, and scrubbed ([[invariants/a-provider-key-never-reaches-a-child|a-provider-key-never-reaches-a-child]]); the files that hold credentials are denied to every restricted grant ([[invariants/the-agent-cannot-reach-what-shapes-its-authority|the-agent-cannot-reach-what-shapes-its-authority]]).
- **A key or a token is a `Secret`: it can be printed by nothing, written only by the store that keeps it, and read by one name.** What a service answers may quote what it was sent, and a failure goes to the run log, which an agent may read; so the secret an attempt sent is struck from everything its failure tells, before any of it is cut to length. A secret under eight characters is not struck: it is a word typed for a local server, and striking it would spoil the text.
- **What a process knows of the accounts is only ever a reading of the stores.** A change checks everything, writes its store, and has the stores read again, which `AccountStore::change` does for whoever makes one; nothing else adds to what is known. Readings are numbered as they begin and only the latest is taken on. Each begins after the write it follows, so the latest has seen every change made here, and nothing older can undo one. Each store is taken on as it is read, the declarations first and the keys one by one last, so a vault that hangs delays no withdrawal; one that cannot be read leaves its accounts as they were. What a removal takes away is dropped as soon as its store is written, and only a reading begun after that can give it back; what older readings say of the rest still counts.
- A file of the declarations or of the keys is changed as it then stands, under a lock that other processes of the product respect; one that is already running learns of the change when it reads the stores anew: an exarchate does so when a window asks it to ([[design/window|window]]), the desktop when it next starts. Each product keeps its own vault entries and declarations file; the shared library holds the machinery ([[decisions/260807_synod-keeps-its-own-accounts|synod-keeps-its-own-accounts]]).
- The OAuth token store is the one credential store both products share, and it is written whole, owner-private and atomically.

## Sign-ins

`openai-chatgpt`, `openai-codex` and `xai-grok` are explicit sign-ins, each a separate service with its own account identity ([[decisions/261008_sign-in-with-chatgpt-token-sharing|sign-in-with-chatgpt-token-sharing]]). A signed-in credential has one owner per account and process, and these rules govern its refresh:

- Every model attempt prepares its account after any retry wait and before the request is built. A preparation failure sends no model request, reports no usage, and is not retried by the model retry budget.
- A store lease (a process gate plus a lock file) serialises refresh, attachment, sign-in and removal across both products and all processes. An account whose token is fresh, and is the one stored, is prepared without it, so an issuer that hangs delays only the accounts that need a refresh. The predecessor is reread under the lease, so a refresh never uses a token a peer has already rotated.
- A refresh failure is typed by whether the issuer may have rotated the token. `NotSubmitted` (provably unsent) and `Rejected` (a 4xx) restore the account to `Ready`, so the next preparation retries. `Ambiguous` (a timeout, a dropped connection, a 5xx, an unusable success body) leaves it `Uncertain`, and an uncertain credential is never replayed in its process.
- A failed write retains the fresh token with its disk predecessor; a later preparation retries that write only. A removed or changed disk account wins over any process-local state.
- The caller's 30-second deadline bounds the lease and the decision to submit; a submitted exchange runs under its own 30-second budget, so lock contention cannot cause an unresolved outcome. Cancellation ends the caller's wait and never abandons an exchange already submitted.
- Uncertain and unsaved outcomes are process-local, so after ambiguity, failed persistence or process death the user may have to sign in again: rotation is not crash-atomic with the issuer.

## Models are listed, never tabulated

- **An account's own listing is the authority on what it serves.** The picker offers only listed models, a bare `--model` resolves to the one account whose listing names it, and the provider source refuses any other choice, so no account is asked for a model it does not list. A kept listing can admit a model but not refuse one: before a name is refused, the account is asked again.
- A listing is kept by the credential it was given to, and on disk between launches ([[invariants/what-is-learnt-under-a-credential-goes-with-it|what-is-learnt-under-a-credential-goes-with-it]]). A menu or picker shows the kept one at once, however old, and asks every signed-in account afresh; a failed refresh leaves it standing. Where no menu is shown, as at a launch straight on a model, a listing under six hours old answers without asking, and an older one that names the model stands in where the service cannot be asked, so nobody loses a saved model for being offline. Context windows come from the listing, else the OpenRouter catalog, else are unknown.
- A selection is an account, a model and, on a routing service, an ordered `UpstreamList` of upstreams sent with fallbacks off. It is checked against the model's endpoints where they can be listed; else the service refuses a wrong one, since no request goes past it.
- The selection persists per project in the XDG state home, outside the working tree. It holds account, model and via; tuning is never replayed, since a remembered effort can be one the new model rejects. A restore that no longer resolves leaves the choice to be made in the window. A resumed run keeps the model that it ran on. The desktop products share the store: a project is the first shared folder, a choice is saved when a conversation starts and when a switch lands, and a draft takes the remembered choice once its model is listed, via and all, until another model is picked.
- A selection carries only the tuning its model takes: an effort or a sampling control that the catalog does not list for the model is left out, wherever the model was chosen. A model the catalog does not know keeps them all. A Claude that cannot stop thinking is given the least effort when asked for none.
- The record keeps reasoning whole; genai owns the per-adapter policy for sending it back, and a Claude is sent a thought only behind the prefix it wrote it after ([[invariants/a-thought-is-sent-only-behind-its-own-prefix|a-thought-is-sent-only-behind-its-own-prefix]]).

## Configuration declares endpoints

- **`config.ral` declares only what exarch cannot know**: a self-hosted or non-built-in endpoint's address and protocol (`completions`, `responses` or `anthropic`). Any other field is refused by name, its value never echoed, for it may be a key, and an error in the file quotes none of it: a syntax, type or run failure gives its line, column, code and a fixed sentence, and a refused declaration names its entry and field, never a value. An address is held to one rule however it was typed: it begins with `http://` or `https://`, and a missing final slash is supplied.
- It lives in the XDG config home, never the working tree, and runs under a deny-all grant ([[invariants/config-ral-runs-without-authority|config-ral-runs-without-authority]]). A redirected endpoint points the agent's own traffic at an arbitrary server, so whoever can write the file can exfiltrate; with exec denied there is no route to the network during evaluation, and the in-process guard is enough ([[design/two-enforcers|two-enforcers]]).
- The file is source a program writes back and a person can still edit, which is why declarations are `.ral` and not an opaque blob.
- Placement of the config home is [[design/exarch-config-dir|exarch-config-dir]]'s.

## Rejected

- A model table in configuration or code: it goes stale; the provider is the source of truth.
- A cost derived from the sign-in kind: a future metered sign-in would be reported free.
- A stored account label: it cannot follow the set it was computed against.

## See also

[[map/exarch/provider|provider map]], [[internals/provider-fault-recovery|provider-fault-recovery]], [[decisions/260625_shared-transport|shared-transport]], [[design/exarch-architecture|exarch-architecture]].
