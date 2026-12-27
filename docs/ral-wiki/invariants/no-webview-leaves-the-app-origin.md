# No webview leaves the app origin

**Every webview may navigate only to the app's own origin, the live frame when live pages are on, and the dev origin in debug builds, and links open only through the checked opener.**

## Why

Model output reaches the window as prose. A navigation to a foreign origin, or a click that hands a link to the system, would expose the command bridge to that origin or run a local program.

## Where

- `navigation_guard` is a plugin, so it covers every webview; it admits `is_own_page` (`tauri://localhost`, `tauri.localhost`, no port), `is_live_frame` only when `DesktopApp::live_pages`, and `is_dev_server` only when `tauri::is_dev()` (`desktop/src/window/app.rs`).
- The opener plugin's injected click handling is off (`desktop/src/window/app.rs`), no capability grants the plugin (`synod/capabilities/default.json`, `exarch-gui/capabilities/default.json`), and `open_url` admits only `http(s)` with a host and `mailto`, through `link_to_follow` (`desktop/src/window/files.rs`).
- Pinned by `the_app_origin_is_admitted_on_every_platform`, `every_other_origin_is_refused` and `a_live_frame_is_admitted_in_webkits_spelling_only` (`app.rs`), and `anything_that_could_run_a_program_is_refused` (`files.rs`).

## See also

[[design/live-page-egress|live-page-egress]], [[invariants/no-live-page-is-served-unsealed|no-live-page-is-served-unsealed]], [[map/desktop|desktop]].
