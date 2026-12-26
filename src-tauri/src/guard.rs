//! Keeps tuxhub's commands to tuxhub's own page.
//!
//! The main window also shows pages of others in frames, and a tool's web
//! interface can have a window of its own. Tauri takes every scheme the app
//! registers (`tool:`, `toolweb:`) for a local page, so tuxhub checks itself:
//! commands come only from its own page in the main window, and the main
//! window shows nothing else.

use tauri::ipc::Invoke;
use tauri::plugin::{Builder, TauriPlugin};
use tauri::{Manager, Runtime, Url};

const MAIN: &str = "main";

/// Whether `url` is tuxhub's own page: the bundled one, or the one of the
/// development server (`dev`).
fn own_page(url: &Url, dev: Option<&Url>) -> bool {
    let bundled = match url.scheme() {
        "tauri" => url.host_str() == Some("localhost"),
        "http" | "https" => url.host_str() == Some("tauri.localhost") && url.port().is_none(),
        _ => false,
    };
    bundled || dev.is_some_and(|d| d.origin().is_tuple() && d.origin() == url.origin())
}

/// Whether a command may run: sent from the window `label` that shows `page`,
/// by the document of `origin` (the browser sets it, a frame has its own).
fn allowed(label: &str, page: &Url, origin: Option<&str>, dev: Option<&Url>) -> bool {
    label == MAIN
        && own_page(page, dev)
        && origin.is_none_or(|o| Url::parse(o).is_ok_and(|o| own_page(&o, dev)))
}

fn dev_url<R: Runtime>(app: &impl Manager<R>) -> Option<Url> {
    tauri::is_dev()
        .then(|| app.config().build.dev_url.clone())
        .flatten()
}

/// Wraps the handler of all commands.
pub fn own_page_only<R: Runtime>(
    handler: impl Fn(Invoke<R>) -> bool + Send + Sync + 'static,
) -> impl Fn(Invoke<R>) -> bool + Send + Sync + 'static {
    move |invoke| {
        let message = &invoke.message;
        let webview = message.webview_ref();
        let origin = message.headers().get("origin");
        let ok = webview.url().is_ok_and(|page| {
            allowed(
                webview.label(),
                &page,
                // An unreadable header is no own page either.
                origin.map(|o| o.to_str().unwrap_or_default()),
                dev_url(webview).as_ref(),
            )
        });
        if ok {
            return handler(invoke);
        }
        invoke.resolver.reject("only tuxhub itself may do this");
        true
    }
}

/// Brings the main window back when a page of others got into it.
pub fn plugin<R: Runtime>() -> TauriPlugin<R> {
    Builder::new("own-page")
        .on_page_load(|webview, load| {
            let url = load.url();
            if webview.label() != MAIN
                || url.scheme() == "about"
                || own_page(url, dev_url(webview).as_ref())
            {
                return;
            }
            eprintln!("the main window left tuxhub's page; going back");
            let home = dev_url(webview).or_else(|| {
                let home = if cfg!(windows) {
                    "http://tauri.localhost/"
                } else {
                    "tauri://localhost/"
                };
                Url::parse(home).ok()
            });
            if let Some(home) = home {
                let _ = webview.navigate(home);
            }
        })
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn only_the_own_page_of_the_main_window_may_send_commands() {
        for own in ["tauri://localhost/", "http://tauri.localhost/x?resume"] {
            assert!(allowed("main", &url(own), None, None), "{own}");
            assert!(!allowed("web-demo", &url(own), None, None));
        }
        let home = url("tauri://localhost/");
        assert!(allowed("main", &home, Some("tauri://localhost"), None));
        for other in [
            "tool://demo/page.html",
            "toolweb://demo/",
            "http://tool.localhost/demo/ui.html",
            "https://example.com/",
            "http://tauri.localhost:8080/",
            "http://tauri.localhost.example.com/",
            "tauri://evil/",
            "data:text/html,x",
        ] {
            assert!(!allowed("main", &url(other), None, None), "{other}");
            // A frame in the own page.
            assert!(!allowed("main", &home, Some(other), None), "{other}");
        }
        for opaque in ["null", ""] {
            assert!(!allowed("main", &home, Some(opaque), None));
        }
    }

    #[test]
    fn the_development_server_counts_only_in_development() {
        let dev = url("http://localhost:1420/");
        let page = url("http://localhost:1420/apps");
        assert!(allowed("main", &page, None, Some(&dev)));
        assert!(!allowed("main", &page, None, None));
        assert!(!allowed(
            "main",
            &url("http://localhost:1421/"),
            None,
            Some(&dev)
        ));
    }
}
