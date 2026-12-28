# Live pages and the network: the seal

**A live page runs in the host webview, past the guest gate, so it runs only in a sealed subframe with no bridge, no network and only vendored libraries, and a promise to the model about it is only as strong as the seal on that platform.**

A *live page* is a block the model fences as `live-html` in its prose. The machine runs what the model executes and the host displays what it says; a live page is the one place the host runs what the model wrote, so containment is the design.

- The guest's network is a destination gate ([[design/egress|egress]]). A live page does not run in the guest but in the app's embedded browser engine, in front of which no gate stands.
- Live pages are a product switch. A product without them registers no scheme, admits no live frame and sets `frame-src` to `'none'`.
- Nothing a page does comes back to the agent: not its render, not its errors.

## The sealed frame

**The page's content enters only a subframe of an opaque origin; the main frame never runs it.**

- The frame is `<iframe sandbox="allow-scripts">`, the attribute set before `src` so the first load is already sealed; the response's own CSP repeats `sandbox allow-scripts`.
- It loads a fixed *inert shell* from the `ral-live` scheme. The shell acts only when framed, and then asks its parent for the page, which arrives as a message. The page is never in a URL, so no URL, dropped link or top-level navigation can carry the model's content into the main frame.
- **No bridge.** Tauri injects its command bridge, with the per-launch invoke key, into the main frame only, and a registered custom scheme counts as a local origin that reaches every app command. A `ral-live` document that ran as the main frame would hold the key; hence the inert shell, and a navigation guard that admits the frame only in WebKit's spelling ([[invariants/no-webview-leaves-the-app-origin|no-webview-leaves-the-app-origin]]).
- **No network source.** The frame's CSP is `default-src 'none'`: script and style inline or from the frame's own origin, images `data:` and `blob:`, `form-action 'none'`, `frame-ancestors` the app origin only, and no `'unsafe-eval'`, so a library that compiles code with `new Function` does not run. One function builds every response, so none omits the policy.
- **A closed server.** The scheme serves the shell, four prelude files and the vendored libraries, by plain paths only: no empty, `.` or `..` segment and no byte outside ASCII alphanumerics and `._-`. An asset answered as `text/html` is refused, because a missing asset resolves to the app's own `index.html`.
- **Only vendored libraries load**: those the prompt names ship with the app, and the frame can fetch nothing else.
- The main page's defences are untouched: the fence reaches it as inert text, its sanitiser drops `<script>`, and its CSP has `script-src 'self'` and one `frame-src` naming the live origin.

## What CSP does not govern

**A content-security policy limits what the document fetches; the engine also acts on the page's behalf, and each such act needs its own closure.**

- *Link hints*: `rel=dns-prefetch` resolves a name the page chose and `rel=preconnect` opens a connection early. A lookup is itself a message: the name carries the page's bytes to the resolver, with no connection and no answer needed.
- *A script-made `target=_blank` link* makes the engine connect to its target although no window opens.
- *WebRTC* gathers ICE candidates by sending UDP to a STUN server.
- `X-DNS-Prefetch-Control: off` is sent, and WebKit ignores it.

## The seal (macOS)

**The seal is three settings on the webview's configuration, applied before the webview exists, none sufficient alone.** The mapping of channel to closure was measured on WebKit; no test pins it, and an engine update can move a channel.

| Setting | Closes |
|---|---|
| `allowedNetworkHosts` = the empty set (private, set by key-value coding) | connection warm-up: `preconnect` and the script-made `target=_blank` link |
| `peerConnectionEnabled` = false (private, set by key-value coding) | WebRTC: no ICE gathering, no STUN or TURN lookup |
| a content rule list blocking `^https?:` and `^wss?:` | name resolution from `dns-prefetch`; repeats the CSP for every load |

- A configuration is accepted only when the webview is built, so the main window is created in code once the seal is ready.
- The seal is per webview: the main page is sealed with its frame, and since it loads nothing from the network it loses nothing.

**A shell is served only once a seal exists, and a seal exists only by read-back.** `NetworkSeal` is a zero-sized token, constructed in one place after the rule list is installed and both private settings are read back and found equal to what was set. The scheme serves the shell only while that token is registered; otherwise it answers 503, the frame never asks for its page, and no source is sent ([[invariants/no-live-page-is-served-unsealed|no-live-page-is-served-unsealed]]).

- Two settings are private API. A later macOS may rename or drop one, and the setter then fails or does nothing; the read-back makes that failure loud (a message on stderr) and total (live pages off).
- The token proves the settings are in force, not that three settings suffice; sufficiency is the measurement above.

## What holds per platform

| Platform | Frame, CSP, no bridge, inert shell | Network seal |
|---|---|---|
| macOS | yes | yes, required before the shell is served |
| Windows | yes | none: the shell is served unconditionally |
| Linux | yes | none: the shell is served unconditionally |

- Off macOS the link-hint, `target=_blank` and WebRTC channels are open, and whether any leaves the machine is unmeasured.
- **A promise that a page reaches no network is true on macOS only.** Off macOS the most that holds is that the frame's CSP names no network source, so the prompt (`synod/data/live.md`) tells the model only that a page loads nothing.
- Each platform spells the frame origin once: `ral-live://localhost` on macOS and Linux, `http://ral-live.localhost` on Windows, and `frame-src` names only the platform's spelling. Naming both would admit, on macOS, a loopback port-80 target a page could navigate itself to.

## Rejected

- **Running the page in the main frame.** It would hold the bridge and the invoke key, the only barrier; allowing it loosens the CSP, the sanitiser and the renderer for all prose.
- **`srcdoc`, `blob:` or `data:` frames.** They inherit the parent's CSP, so `script-src 'self'` blocks their inline scripts; making them work loosens the main page for everything.
- **Page source in the frame's URL.** Every such URL becomes a page, and one navigated to would carry the model's content into the main frame.
- **Loosening the sanitiser.** Passing `<script>` through admits the model's code to the main frame's DOM, with the bridge.
- **A boolean "sealed" flag.** A flag is a claim by whoever sets it, settable before the evidence exists; the token is the evidence, and its absence needs no code to be correct.
- **Lockdown Mode or a dead proxy as the seal.** Each alone leaves channels open.
- **A setting that gives pages the network.** No product option admits one.

## See also

[[design/egress|egress]] for the guest's gate; [[map/desktop|desktop]] for the window files.
