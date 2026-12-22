# tauri-runtime-wry 2.12.2, patched

This is the published crate `tauri-runtime-wry` 2.12.2 from crates.io with two
changes, used through `[patch.crates-io]` in the workspace `Cargo.toml`.

## The problem

`Context` is cloned and dropped on any thread: every `AppHandle`, window and
webview holds one, and every async command drops its webview on a tokio worker
when it returns, while the main thread clones the webview for the next IPC
request. `Context` contained `DispatcherMainThreadContext` by value, which holds
tao's `EventLoopWindowTarget`, and on Linux that holds
`Rc<RefCell<HashSet<WindowId>>>`. Each clone or drop of a `Context` changed the
non-atomic count of that `Rc` from whatever thread it ran on. Races lost counts,
the `Rc` was freed while still in use, and glibc aborted with
"double free or corruption" (tuxhub 0.18.0 on 2026-12-18; upstream report:
tauri-apps/tauri#15408).

## The change

`Context::main_thread` is an `Arc<DispatcherMainThreadContext<T>>`, created once
in `Wry::init`. Clones of `Context` only touch the atomic count of that `Arc`;
the `Rc` inside is cloned once, on the main thread. All changes are in
`src/lib.rs`; search for `main_thread: Arc`.

## The second change

On Linux, dropping a webview also ends its web process (`terminate_web_process`
in `src/lib.rs`). WebKit keeps the process of a closed page for later pages,
with about 100 MB for the page of tuxhub, so unloading the hidden window would
free nothing.

## Updating

Remove this folder and the `[patch.crates-io]` entry once a tauri-runtime-wry
release no longer clones `DispatcherMainThreadContext` with every `Context` and
ends the web process of a dropped webview.
Until then, a tauri update must bring this copy to the new version: copy the new
release here and apply both changes again. `cargo tree -i tauri-runtime-wry` shows
whether the patch is still in use (a version mismatch makes cargo skip it).
