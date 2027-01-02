// tuxhub bridge for tool interfaces.
//
// Include it in the tool's HTML page:
//   <script src="/__tuxhub/bridge.js"></script>
//
// It provides `window.tuxhub`:
//   await tuxhub.call("method", { ... })    // JSON-RPC call to the tool's rpc process
//   await tuxhub.action("toggle")           // run an action declared in tuxhub.toml
//   await tuxhub.getSettings()              // saved settings
//   await tuxhub.saveSettings({ key: 1 })   // save and send to the process
//   await tuxhub.launch()                   // launch the tool in its own window
//   tuxhub.hold(true)                       // the page has something unsaved: tuxhub does not
//                                           // unload it while its window is hidden. Typing into
//                                           // a text field does this by itself, until the page
//                                           // is left or its #hash changes
//   tuxhub.page({ page, height })           // System only: the page shown, and the height it needs
//                                           // when tuxhub shows the rest of it below the frame
//   tuxhub.on("open-page", ({ hash }) => …) // System only: tuxhub asks for a page
//   tuxhub.on("status", (params) => …)      // notifications from the process
//   tuxhub.on("theme", ({ dark }) => …)     // light or dark appearance of tuxhub
//   tuxhub.on("locale", ({ locale }) => …)  // user interface language, for example "en" or "de"
//   tuxhub.on("files-dropped", ({ paths, x, y }) => …)  // files dropped on the page (regular
//                                           // files that exist; x, y in the page's coordinates)
(() => {
  if (window.tuxhub) return;
  const pending = new Map();
  const listeners = new Map();
  let next = 0;

  window.addEventListener("message", (ev) => {
    if (ev.source !== window.parent) return;
    const m = ev.data;
    if (!m || m.tuxhub !== 1) return;
    if (m.reply != null) {
      const p = pending.get(m.reply);
      if (!p) return;
      pending.delete(m.reply);
      if (m.error != null) p.reject(new Error(m.error));
      else p.resolve(m.result);
    } else if (m.event) {
      for (const cb of listeners.get(m.event) ?? []) cb(m.params);
      for (const cb of listeners.get("*") ?? []) cb(m.event, m.params);
    }
  });

  function request(op, payload) {
    return new Promise((resolve, reject) => {
      const id = ++next;
      pending.set(id, { resolve, reject });
      window.parent.postMessage({ tuxhub: 1, id, op, ...payload }, "*");
    });
  }

  const hold = (on) => window.parent.postMessage({ tuxhub: 1, op: "hold", on: Boolean(on) }, "*");
  window.addEventListener("input", (ev) => {
    const el = ev.composedPath()[0];
    const text = el.tagName === "INPUT" && !["checkbox", "radio", "range", "search"].includes(el.type);
    if (text || el.tagName === "TEXTAREA" || el.isContentEditable) hold(true);
  }, true);
  window.addEventListener("hashchange", () => hold(false), true);

  window.tuxhub = {
    hold,
    page: (page) => window.parent.postMessage({ tuxhub: 1, op: "page", ...page }, "*"),
    call: (method, params = {}) => request("call", { method, params }),
    action: (action) => request("action", { action }),
    getSettings: () => request("getSettings", {}),
    saveSettings: (values) => request("saveSettings", { values }),
    launch: () => request("launch", {}),
    on(event, cb) {
      if (!listeners.has(event)) listeners.set(event, new Set());
      listeners.get(event).add(cb);
      return () => listeners.get(event).delete(cb);
    },
  };

  window.parent.postMessage({ tuxhub: 1, op: "ready" }, "*");
})();
