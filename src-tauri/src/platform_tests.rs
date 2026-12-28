use super::*;
use serde_json::json;

#[test]
fn decodes() {
    assert_eq!(percent_decode("a%20b.html"), "a b.html");
    assert_eq!(percent_decode("100%"), "100%");
    assert_eq!(percent_decode("%2"), "%2");
}

/// Randfall 9 and 4.6: `--page system` (also from a second start) opens
/// the System page; an unknown page or a missing value opens nothing.
#[test]
fn the_page_argument_knows_only_the_system_page() {
    let page = |args: &[&str]| page_arg(args.iter().map(|s| s.to_string()));
    assert_eq!(page(&["tuxhub", "--page", "system"]), Some("system"));
    assert_eq!(
        page(&["tuxhub", "--minimized", "--page=system"]),
        Some("system")
    );
    for args in [
        &["tuxhub"][..],
        &["tuxhub", "--page"],
        &["tuxhub", "--page", "store"],
        &["tuxhub", "--page", "../system"],
        &["tuxhub", "--page=SYSTEM"],
        &["tuxhub", "system"],
    ] {
        assert_eq!(page(args), None, "{args:?}");
    }
}

#[test]
fn tool_interfaces_get_the_bridge_web_awesome_and_the_theme_from_the_hub() {
    let (js, mime) = hub_file("__tuxhub/webawesome.js").unwrap();
    assert_eq!(mime, "text/javascript");
    assert!(js.len() > 100_000, "the component bundle");
    let (css, mime) = hub_file("__tuxhub/webawesome.css").unwrap();
    assert_eq!(mime, "text/css");
    assert!(!css.is_empty());
    let (theme, _) = hub_file("__tuxhub/theme.css").unwrap();
    assert_eq!(theme, include_bytes!("../../ui-kit/theme.css"));
    assert_eq!(
        hub_file("__tuxhub/bridge.js").unwrap().0,
        BRIDGE_JS.as_bytes()
    );
    for other in [
        "__tuxhub/",
        "__tuxhub/../tool.json",
        "__tuxhub/VERSION-webawesome",
        "ui/theme.css",
    ] {
        assert!(hub_file(other).is_none(), "{other}");
    }
}

fn tool_target_at(url: &str) -> (String, String) {
    let uri: tauri::http::Uri = url.parse().unwrap();
    tool_target(&uri)
}

#[test]
fn tool_urls_name_the_tool_in_the_host() {
    let at = tool_target_at;
    assert_eq!(
        at("tool://fliq/ui/index.html"),
        ("fliq".into(), "ui/index.html".into())
    );
    // Another host cannot name a tool in its path.
    assert_eq!(at("http://x.localhost/fliq/ui").0, "x.localhost");
}

#[cfg(windows)]
#[test]
fn tool_urls_name_the_tool_in_the_path_on_windows() {
    let at = tool_target_at;
    assert_eq!(
        at("http://tool.localhost/fliq/ui/a%20b.png"),
        ("fliq".into(), "ui/a b.png".into())
    );
    assert_eq!(
        at("http://tool.localhost/fliq"),
        ("fliq".into(), String::new())
    );
    assert_eq!(at("http://tool.localhost/"), (String::new(), String::new()));
}

/// Two tools under one host would share an origin, and so read each other's
/// files and storage.
#[cfg(not(windows))]
#[test]
fn no_host_serves_several_tools_outside_windows() {
    for url in [
        "tool://tool.localhost/fliq/ui/index.html",
        "http://tool.localhost/fliq/ui/index.html",
    ] {
        assert_eq!(
            tool_target_at(url),
            ("tool.localhost".into(), "fliq/ui/index.html".into()),
            "{url}"
        );
    }
}

#[test]
fn bundled_workshop_names_the_systems_of_every_app() {
    let entries = parse_workshop(WORKSHOP_BUNDLED).unwrap();
    // Systems ships with tuxhub and is not in the store.
    assert!(entries.iter().all(|e| e.id != builtin::SYSTEMS));
    assert_eq!(entries.len(), 6);
    let on = |p| {
        entries
            .iter()
            .filter(|e| e.supports(p))
            .map(|e| e.id.as_str())
            .collect::<Vec<_>>()
    };
    assert_eq!(on(tools::Platform::Linux).len(), 6);
    assert_eq!(on(tools::Platform::Windows), ["fliq", "gif-color-changer"]);
}

#[test]
fn workshop_index_uses_the_source_of_this_system() {
    let s = json!([{
        "id": "both", "name": "Both", "repo": "o/both",
        "platforms": ["linux", "windows"],
        "source": { "type": "github-release", "asset": "*.AppImage" },
        "sources": { "windows": { "type": "github-release", "asset": "*_x64-setup.exe" } },
    }])
    .to_string();
    let e = &parse_workshop(&s).unwrap()[0];
    let want = match tools::Platform::current() {
        tools::Platform::Linux => "*.AppImage",
        tools::Platform::Windows => "*_x64-setup.exe",
    };
    assert!(matches!(&e.source, Source::GithubRelease { asset } if asset == want));
}
