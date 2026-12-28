//! Files the web view loads: tool pages and app icons, and files dropped on a page.

use crate::*;

/// JavaScript bridge that tool interfaces load with `<script src="/__tuxhub/bridge.js">`.
pub(crate) const BRIDGE_JS: &str = include_str!("../bridge.js");

/// Files every tool interface may load from the hub (`/__tuxhub/<name>`):
/// the bridge, the Web Awesome components of the interfaces tuxhub ships
/// (bundled by `tool-kit/vendor-webawesome.sh`) and the shared theme.
pub(crate) fn hub_file(path: &str) -> Option<(&'static [u8], &'static str)> {
    Some(match path.strip_prefix("__tuxhub/")? {
        "bridge.js" => (BRIDGE_JS.as_bytes(), "text/javascript"),
        "webawesome.js" => (
            include_bytes!("../../tool-kit/webawesome.js").as_slice(),
            "text/javascript",
        ),
        "webawesome.css" => (
            include_bytes!("../../tool-kit/webawesome.css").as_slice(),
            "text/css",
        ),
        "theme.css" => (
            include_bytes!("../../../ui-kit/theme.css").as_slice(),
            "text/css",
        ),
        _ => return None,
    })
}

/// Most files one drop forwards to a tool page.
pub(crate) const MAX_DROPPED: usize = 100;

/// The dropped paths a tool page gets (`files-dropped`): absolute paths of
/// regular files that exist; links, folders and anything else are left out.
#[tauri::command]
pub(crate) fn files_check(paths: Vec<String>) -> Vec<String> {
    paths
        .into_iter()
        .take(MAX_DROPPED)
        .filter(|p| {
            let path = Path::new(p);
            path.is_absolute()
                && p.len() <= 4096
                && std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
        })
        .collect()
}

/// What a tool page may show in frames: its own pages and the web, but not
/// the interface of another tool (`tool:`, `toolweb:`), whose buttons it could
/// put under its own. WebKit ignores `frame-ancestors` for these schemes.
pub(crate) const FRAMES_OF_TOOLS: &str = "frame-src 'self' http: https: data: blob:";

/// Serves files from the folder of a tool: `tool://<id>/<path>`.
pub(crate) fn serve_tool<R: tauri::Runtime>(
    app: &AppHandle<R>,
    uri: &tauri::http::Uri,
) -> Response<Vec<u8>> {
    let reply = |status: StatusCode, mime: &str, body: Vec<u8>| {
        Response::builder()
            .status(status)
            .header(header::CONTENT_TYPE, mime)
            // No Access-Control-Allow-Origin: only the page of the same tool
            // reads these files.
            // Revalidate on every load, so an updated tool shows its new
            // interface without restarting tuxhub.
            .header(header::CACHE_CONTROL, "no-cache")
            .header(header::CONTENT_SECURITY_POLICY, FRAMES_OF_TOOLS)
            .body(body)
            .unwrap()
    };
    let not_found = || reply(StatusCode::NOT_FOUND, "text/plain", b"not found".to_vec());

    let (id, path) = tool_target(uri);
    let id = id.as_str();
    if let Some((body, mime)) = hub_file(&path) {
        return reply(StatusCode::OK, mime, body.to_vec());
    }
    // A linked folder can be a checkout: never its .git or .env.
    // And nothing Windows takes for another drive or computer: looking it up
    // alone would already log in there.
    if !crate::manifest::safe_relative(&path) || path.split('/').any(|part| part.starts_with('.')) {
        return not_found();
    }
    let hub = app.state::<Hub>();
    let Ok(inst) = tools::load(&hub.tools_dir, id) else {
        return not_found();
    };
    let Some(root) = inst
        .root_dir(&hub.tools_dir)
        .and_then(|r| r.canonicalize().ok())
    else {
        return not_found();
    };
    let Ok(file) = root.join(&path).canonicalize() else {
        return not_found();
    };
    // Never serve anything outside the tool folder.
    if !file.starts_with(&root) || !file.is_file() {
        return not_found();
    }
    match std::fs::read(&file) {
        Ok(body) => reply(StatusCode::OK, mime_for(&file), body),
        Err(_) => not_found(),
    }
}

/// The tool and the file a tool URL names: `tool://<id>/<path>`, or on
/// Windows, where the system's web view serves the scheme as
/// `http://tool.localhost/…`, `http://tool.localhost/<id>/<path>`. Elsewhere
/// that host names no tool: all tools would share its origin.
pub(crate) fn tool_target(uri: &tauri::http::Uri) -> (String, String) {
    let path = uri.path().trim_start_matches('/');
    match uri.host() {
        Some("tool.localhost") if cfg!(windows) => {
            let (id, rest) = path.split_once('/').unwrap_or((path, ""));
            (percent_decode(id), percent_decode(rest))
        }
        host => (host.unwrap_or_default().to_string(), percent_decode(path)),
    }
}

/// Icons of installed apps (`appicon://localhost/<path>`): only PNG and SVG
/// files inside the icon folders of the XDG data folders (see
/// [`local_apps::read_icon`]). They are served as inert images: no script of
/// an SVG runs, and the type is never guessed.
pub(crate) fn serve_app_icon(uri: &tauri::http::Uri) -> Response<Vec<u8>> {
    serve_app_icon_in(uri, &local_apps::data_dirs())
}

pub(crate) fn serve_app_icon_in(uri: &tauri::http::Uri, dirs: &[PathBuf]) -> Response<Vec<u8>> {
    let path = PathBuf::from(percent_decode(uri.path()));
    let builder = Response::builder()
        .header(
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; style-src 'unsafe-inline'; sandbox",
        )
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    match local_apps::read_icon(&path, dirs) {
        Some(body) => builder
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, mime_for(&path))
            .body(body)
            .unwrap(),
        None => builder
            .status(StatusCode::NOT_FOUND)
            .header(header::CONTENT_TYPE, "text/plain")
            .body(b"not found".to_vec())
            .unwrap(),
    }
}

pub(crate) fn mime_for(p: &Path) -> &'static str {
    match p
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase()
        .as_str()
    {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript",
        "css" => "text/css",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "wasm" => "application/wasm",
        "txt" | "md" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

pub(crate) fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Some(b) = std::str::from_utf8(&bytes[i + 1..i + 3])
                .ok()
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}
