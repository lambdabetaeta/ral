//! Links in the conversation open in the user's own programs.

use crate::desktop_app::DesktopApp;
use tauri::{AppHandle, State};

/// Untrusted links admit only hosted http(s) or mailto; other schemes can execute local files.
pub(crate) fn link_to_follow(raw: &str, product_name: &str) -> Result<url::Url, String> {
    let refuse = || {
        format!(
            "{product_name} opens only web and email links, and {raw} is neither, so it was not opened."
        )
    };
    let url = url::Url::parse(raw).map_err(|_| refuse())?;
    match url.scheme() {
        "http" | "https" if url.host().is_some() => Ok(url),
        "mailto" => Ok(url),
        _ => Err(refuse()),
    }
}

#[tauri::command]
pub(crate) fn open_url(
    app: AppHandle,
    desktop: State<'_, &'static DesktopApp>,
    url: String,
) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let link = link_to_follow(&url, desktop.product.name)?;
    app.opener()
        .open_url(link.as_str(), None::<&str>)
        .map_err(|e| format!("Could not open {url}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_and_email_links_are_followed() {
        for (link, followed) in [
            (
                "https://example.com/page?q=1",
                "https://example.com/page?q=1",
            ),
            ("http://example.com", "http://example.com/"),
            ("HTTPS://Example.com/", "https://example.com/"),
            ("mailto:someone@example.com", "mailto:someone@example.com"),
        ] {
            assert_eq!(
                link_to_follow(link, "Synod").as_ref().map(url::Url::as_str),
                Ok(followed)
            );
        }
    }

    #[test]
    fn anything_that_could_run_a_program_is_refused() {
        for link in [
            "cmd.exe",
            "calc",
            "./run.bat",
            "../x.exe",
            r"\\host\share\x.exe",
            "//host/share/x.exe",
            r"C:\Windows\System32\cmd.exe",
            "C:/Windows/System32/cmd.exe",
            "file:///C:/Windows/System32/cmd.exe",
            "file://host/share/x.exe",
            "javascript:alert(1)",
            "ms-settings:",
            "search-ms:query=x",
            "vbscript:x",
            "tel:123",
            "http://",
            "",
        ] {
            assert!(link_to_follow(link, "Synod").is_err(), "{link}");
        }
    }
}
