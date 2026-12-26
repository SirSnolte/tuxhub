<script lang="ts">
  import { t } from "./i18n.svelte";
  import { onDestroy } from "svelte";
  import { hold } from "./unload";
  import { api, errText, type Tool } from "./api";
  import { toast } from "./state.svelte";
  import { launchedKey } from "./installed-apps";
  import { platform } from "./platform.svelte";

  let { tool }: { tool: Tool } = $props();

  const id = $derived(tool.entry.id);
  // Keep path and query of web_url; host and port are handled by the proxy.
  // Windows' web view cannot keep the tool in a custom scheme's host, so the
  // local web interface loads directly there; one that forbids embedding
  // opens in its own window.
  const src = $derived.by(() => {
    try {
      const u = new URL(tool.manifest.web_url!);
      if (platform.os === "windows") return u.href;
      return `toolweb://${id}${u.pathname}${u.search}`;
    } catch {
      return "";
    }
  });
  const local = $derived.by(() => {
    try {
      const h = new URL(tool.manifest.web_url!).hostname;
      return h === "localhost" || h === "[::1]" || h.startsWith("127.");
    } catch {
      return false;
    }
  });

  // Everything but replacing tuxhub's own window.
  const SANDBOX = "allow-scripts allow-same-origin allow-forms allow-modals allow-popups allow-downloads";

  let reachable = $state<boolean | null>(null);
  let frame = $state<HTMLIFrameElement>();
  let timer: ReturnType<typeof setTimeout> | undefined;

  // While the web interface does not respond, check again every 2 seconds.
  async function poll() {
    clearTimeout(timer);
    try {
      reachable = await api.webStatus(id);
    } catch (e) {
      reachable = false;
      toast(errText(e));
      return;
    }
    if (!reachable) timer = setTimeout(poll, 2000);
  }
  poll();
  // The page shown here may hold text that is not saved.
  onDestroy(hold());
  onDestroy(() => clearTimeout(timer));

  async function start() {
    try {
      const started = await api.launch(id);
      toast(t(launchedKey(started, "web.startedWaiting"), { name: tool.entry.name }), "info");
      poll();
    } catch (e) {
      toast(errText(e));
    }
  }

  export const openWindow = () => api.webWindow(id).catch((e) => toast(errText(e)));

  /** Reloads the embedded page. */
  export function reconnect() {
    if (frame) frame.src = src;
    else poll();
  }
</script>

<div class="web">
  {#if reachable === null}
    <p class="checking muted"><wa-spinner></wa-spinner>{t("web.checking")}</p>
  {:else if !reachable}
    <wa-card class="empty">
      <div class="empty-body">
        <p>{t("web.unreachable", { name: tool.entry.name })}</p>
        {#if tool.can_launch}
          <wa-button variant="brand" onclick={start}>{t("web.start", { name: tool.entry.name })}</wa-button>
        {/if}
        <p class="muted small">{t("web.autoAppear")}</p>
      </div>
    </wa-card>
  {:else if local}
    <iframe bind:this={frame} class="card" title={tool.entry.name} {src} sandbox={SANDBOX}></iframe>
    <p class="muted small">
      {t("web.wsHint")}
    </p>
  {:else}
    <iframe bind:this={frame} class="card" title={tool.entry.name} src={tool.manifest.web_url} sandbox={SANDBOX}></iframe>
  {/if}
</div>

<style>
  .web {
    display: flex;
    flex-direction: column;
    gap: var(--wa-space-xs);
    flex: 1;
    min-height: 0;
  }
  iframe {
    flex: 1;
    min-height: 480px;
    width: 100%;
    padding: 0;
    overflow: hidden;
  }
  .checking {
    display: flex;
    align-items: center;
    gap: var(--wa-space-xs);
  }
  .empty-body {
    display: grid;
    justify-items: center;
    gap: var(--wa-space-s);
    padding: var(--wa-space-xl) var(--wa-space-l);
    text-align: center;
  }
</style>
