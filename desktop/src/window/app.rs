//! Main window creation, origin guard, and Tauri application runner.

use crate::product::Product;
use crate::window::{accounts, conversation, files, highlight, live, state};
use exarch::provider::Holdings;
use tauri::Manager;

pub(crate) fn run(product: &'static Product, context: tauri::Context<tauri::Wry>) {
    let accounts = state::Accounts::new(
        crate::assistant::accounts::prepare(product).map(|store| Holdings::new(store, product.app)),
    );

    let mut builder = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        // Only the checked open_url command may open transcript links; disable injected click handling.
        .plugin(
            tauri_plugin_opener::Builder::new()
                .open_js_links_on_click(false)
                .build(),
        )
        .plugin(navigation_guard(product.live_pages));

    if product.live_pages {
        builder = builder.register_uri_scheme_protocol(live::SCHEME, live::serve);
    }

    builder
        .manage(product)
        .manage(state::Running::default())
        .manage(accounts)
        .manage(state::Review::default())
        .manage(state::SignIn::default())
        .setup(move |app| open_main_window(app.handle(), product.live_pages).map_err(Into::into))
        .invoke_handler(tauri::generate_handler![
            accounts::list_accounts,
            accounts::save_key,
            accounts::forget_key,
            accounts::save_endpoint,
            accounts::forget_endpoint,
            accounts::sign_in,
            accounts::cancel_sign_in,
            conversation::bootstrap,
            conversation::choose_folders,
            conversation::list_models,
            conversation::start_conversation,
            conversation::switch_model,
            conversation::end_conversation,
            conversation::change_folder,
            conversation::send_message,
            conversation::stop_job,
            conversation::recall_queued,
            conversation::rewind,
            files::open_file,
            files::open_url,
            highlight::highlight_ral,
        ])
        // One close owner waits with bounded grace; repeated requests cannot bypass it.
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                if let Some(close) = window.state::<state::Running>().begin_close() {
                    let window = window.clone();
                    std::thread::spawn(move || {
                        close.wait();
                        let _ = window.destroy();
                    });
                }
            }
        })
        .run(context)
        .unwrap_or_else(|e| panic!("{}'s window could not start: {e}", product.name));
}

/// Declared in tauri.conf.json with `create: false`: macOS fixes the webview's
/// configuration at creation, so the window waits for the sealed one.
fn open_main_window(
    app: &tauri::AppHandle,
    #[cfg_attr(
        not(target_os = "macos"),
        expect(
            unused_variables,
            reason = "only macOS seals live webview configurations"
        )
    )]
    live_pages: bool,
) -> tauri::Result<()> {
    let config = app
        .config()
        .app
        .windows
        .first()
        .expect("tauri.conf.json declares the main window");
    let window = tauri::WebviewWindowBuilder::from_config(app, config)?;
    #[cfg(target_os = "macos")]
    let window = if live_pages {
        window.with_webview_configuration({
            let app = app.clone();
            crate::window::seal::configuration(move |sealed| match sealed {
                Ok(sealed) => {
                    app.manage(sealed);
                }
                Err(why) => ral_core::errln!("{why}"),
            })
        })
    } else {
        window
    };
    window.build()?;
    Ok(())
}

/// A plugin guards every webview, including the one declared in tauri.conf.json.
fn navigation_guard(live_pages: bool) -> tauri::plugin::TauriPlugin<tauri::Wry> {
    tauri::plugin::Builder::new("navigation-guard")
        .on_navigation(move |webview, url| {
            is_own_page(url)
                || (live_pages && is_live_frame(url))
                || is_dev_server(url, webview.config().build.dev_url.as_ref())
        })
        .build()
}

/// Accept only Tauri's embedded origins, without a port.
fn is_own_page(url: &tauri::Url) -> bool {
    let host = url.host_str();
    url.port().is_none()
        && match url.scheme() {
            "tauri" => host == Some("localhost"),
            "http" | "https" => host == Some("tauri.localhost"),
            _ => false,
        }
}

/// `WebKit` asks the guard about subframe loads, so a live frame must pass in `WebKit`'s
/// spelling; `WebView2` asks only about top-level loads, so its spelling never does.
/// A top-level live frame is inert (`live-frame.js`).
fn is_live_frame(url: &tauri::Url) -> bool {
    url.scheme() == live::SCHEME && url.host_str() == Some("localhost") && url.port().is_none()
}

/// The configured dev origin is trusted only in debug builds.
fn is_dev_server(url: &tauri::Url, dev_url: Option<&tauri::Url>) -> bool {
    tauri::is_dev() && dev_url.is_some_and(|dev| dev.origin() == url.origin())
}

#[cfg(test)]
mod tests {
    use super::{is_live_frame, is_own_page};

    fn own(url: &str) -> bool {
        is_own_page(&url.parse().expect("a well-formed test URL"))
    }

    fn live(url: &str) -> bool {
        is_live_frame(&url.parse().expect("a well-formed test URL"))
    }

    #[test]
    fn the_app_origin_is_admitted_on_every_platform() {
        assert!(own("tauri://localhost/index.html"));
        assert!(own("http://tauri.localhost/"));
        assert!(own("https://tauri.localhost/index.html#top"));
    }

    #[test]
    fn every_other_origin_is_refused() {
        for url in [
            "https://example.com/",
            "http://tauri.localhost.example.com/",
            "http://tauri.localhost:8080/",
            "http://localhost/",
            "tauri://evil/",
            "file:///C:/Windows/win.ini",
            "data:text/html,<p>hi</p>",
            "javascript:alert(1)",
            "about:blank",
        ] {
            assert!(!own(url), "{url} should be refused");
        }
    }

    #[test]
    fn a_live_frame_is_admitted_in_webkits_spelling_only() {
        assert!(live("ral-live://localhost/"));
        for url in [
            "http://ral-live.localhost/",
            "https://ral-live.localhost/",
            "ral-live://evil/",
            "ral-live://localhost:8080/",
        ] {
            assert!(!live(url), "{url} should be refused");
        }
    }
}
