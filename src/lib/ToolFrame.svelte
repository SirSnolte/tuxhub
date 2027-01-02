<script lang="ts">
  // The page a tool brings itself (`ui` in its tuxhub.toml), with the bridge
  // it reaches tuxhub through (see bridge.js). Used by the page of a tool, the
  // System page and the System tab of the settings.
  import { onDestroy } from "svelte";
  import { platform } from "./platform.svelte";
  import { toolOrigin, toolUrl } from "./tool-url";
  import { api, errText, type LiveNote } from "./api";
  import { hub, onLiveEvent, onToolEvent, toast } from "./state.svelte";
  import { i18n, t } from "./i18n.svelte";
  import { isBackupPath } from "./backup-model";
  import { dropTarget } from "./drop.svelte";
  import { hold } from "./unload";

  let {
    id,
    title,
    ui,
    query = "",
    live = false,
    height = null,
    onchanged = () => {},
    onpage,
  }: {
    /** The tool. */
    id: string;
    /** Name of the frame for screen readers. */
    title: string;
    /** The page, relative to the tool folder. */
    ui: string;
    /** Appended to the address, for example `?part=settings`. */
    query?: string;
    /** The tool has a live service; its notifications reach the page. */
    live?: boolean;
    /** Only this high, in pixels; null fills the room there is. */
    height?: number | null;
    /** The page tells which of its pages it shows (`tuxhub.page`). */
    onpage?: (shown: { page: string; height: number | null; sort: string | null }) => void;
    /** Something the page did may change what tuxhub lists. */
    onchanged?: () => void;
  } = $props();

  const status = $derived(hub.status[id]);

  let frame = $state<HTMLIFrameElement>();
  /** The frame stays hidden until its page has loaded, so it never flashes white. */
  let frameLoaded = $state(false);

  function post(msg: Record<string, unknown>) {
    frame?.contentWindow?.postMessage({ tuxhub: 1, ...msg }, toolOrigin(platform.os, id));
  }

  /** Opens a page inside the frame, such as `programs/steam`. */
  export function openPage(hash: string) {
    post({ event: "open-page", params: { hash } });
  }

  /** Files dropped on the tool's page go to the page as `files-dropped` (only regular files
   * that exist; the backend checks them). */
  async function filesDropped(paths: string[], x: number, y: number) {
    try {
      const files = await api.filesCheck(paths);
      if (files.length) post({ event: "files-dropped", params: { paths: files, x: Math.round(x), y: Math.round(y) } });
    } catch (e) {
      toast(errText(e));
    }
  }

  /** Set while the page has something that is not saved. */
  let release: (() => void) | undefined;
  onDestroy(() => release?.());

  function onmessage(ev: MessageEvent) {
    // A site the frame went to by a link is not the tool any more.
    if (!frame || ev.source !== frame.contentWindow || ev.origin !== toolOrigin(platform.os, id)) return;
    const msg = ev.data;
    if (!msg || msg.tuxhub !== 1) return;
    if (msg.op === "ready") {
      post({ event: "theme", params: { dark: matchMedia("(prefers-color-scheme: dark)").matches } });
      post({ event: "locale", params: { locale: i18n.locale } });
      if (status) post({ event: "status", params: status });
      return;
    }
    if (msg.op === "page") {
      const needs = Number(msg.height);
      onpage?.({
        page: String(msg.page),
        height: msg.height != null && Number.isFinite(needs) ? Math.max(0, needs) : null,
        sort: typeof msg.sort === "string" ? msg.sort : null,
      });
      return;
    }
    if (msg.op === "hold") {
      release?.();
      release = msg.on ? hold() : undefined;
      return;
    }
    const ops: Record<string, () => Promise<unknown>> = {
      call: () => api.call(id, String(msg.method), msg.params ?? {}),
      action: () => api.action(id, String(msg.action)),
      getSettings: () => api.getSettings(id),
      saveSettings: () => api.saveSettings(id, msg.values ?? {}),
      launch: () => api.launch(id),
    };
    const op = ops[msg.op];
    const result = op ? op() : Promise.reject(t("tool.unknownOp", { op: String(msg.op) }));
    result
      .then((value) => post({ reply: msg.id, result: value ?? null }))
      .catch((e) => post({ reply: msg.id, error: errText(e) }))
      // A request to the tool changes nothing tuxhub lists; refreshing the
      // tools after each one would query every installation per edit.
      .finally(() => {
        if (msg.op !== "call") onchanged();
      });
  }

  $effect(() => {
    post({ event: "locale", params: { locale: i18n.locale } });
  });

  const off = onToolEvent((ev) => {
    if (ev.addon === id) post({ event: ev.method, params: ev.params });
  });
  // The page of a live tool hears its service through the live interface.
  const offLive = onLiveEvent((ev) => {
    const note = ev as LiveNote;
    if (live && note.tool === id) post({ event: note.method, params: note.params });
  });
  onDestroy(() => {
    off();
    offLive();
  });
</script>

<svelte:window {onmessage} />

<!--
  The page has its own origin (tool://<id>), separate from tuxhub and from
  other tools, so it can only reach tuxhub through the bridge (postMessage).
  On Windows all tool pages share the origin http://tool.localhost, still
  separate from tuxhub.
  allow-same-origin keeps that origin: with an opaque origin WebKitGTK does
  not load the page's scripts and stylesheets from the tool: scheme.
  The page background is transparent, so its cards sit on the tuxhub page.
  For a live tool, `call` and `action` go over its live service, which
  tuxhub starts when needed.
-->
<iframe
  bind:this={frame}
  class="tool-ui"
  class:loading={!frameLoaded}
  class:fixed={height !== null}
  style:height={height === null ? undefined : `${height}px`}
  {title}
  src={toolUrl(platform.os, id, ui) + query}
  onload={() => (frameLoaded = true)}
  use:dropTarget={{ accepts: (p) => p.some((x) => !isBackupPath(x)), drop: filesDropped }}
  sandbox="allow-scripts allow-same-origin allow-forms allow-modals allow-popups"
></iframe>

<style>
  /* The page of a tool keeps room for card shadows around its content: pull
     the frame out by that much, so its cards line up with the hub's own. */
  .tool-ui {
    flex: 1;
    min-height: 320px;
    margin: calc(-1 * var(--wa-space-2xs));
    width: calc(100% + 2 * var(--wa-space-2xs));
    border: 0;
    background: transparent;
  }
  .tool-ui.fixed {
    flex: none;
    min-height: 0;
  }
  /* Until the page has applied its styles and theme, WebKitGTK paints the
     frame with a light default background. */
  .tool-ui.loading {
    visibility: hidden;
  }
</style>
