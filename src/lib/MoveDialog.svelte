<script lang="ts">
  // Moves an AppImage to a folder the user chooses, for example on another
  // drive. Its start menu entry, autostart and place in the sidebar follow.
  import { FolderOpen } from "@lucide/svelte";
  import { api, errText } from "./api";
  import { t } from "./i18n.svelte";
  import { toast } from "./state.svelte";
  import { moveReason, type WEntry } from "./workshop-model";

  let { entry, running, onclose }: { entry: WEntry | null; running: boolean; onclose: (moved: boolean) => void } = $props();

  let folder = $state<string | null>(null);
  let moving = $state(false);
  let failed = $state("");

  const source = $derived(entry?.lead.view?.app.source);
  const from = $derived(source?.kind === "appimage" ? source.path.slice(0, source.path.lastIndexOf("/")) || "/" : "");

  $effect(() => {
    if (entry) {
      folder = null;
      failed = "";
    }
  });

  async function choose() {
    try {
      folder = (await api.localAppMoveFolder(t("mv.choose"))) ?? folder;
      failed = "";
    } catch (e) {
      failed = errText(e);
    }
  }

  async function move() {
    if (!entry?.lead.desktopId || !folder) return;
    const name = entry.name;
    moving = true;
    failed = "";
    try {
      await api.localAppMove(entry.lead.desktopId, folder);
      toast(t("mv.done", { name, folder }), "info");
      onclose(true);
    } catch (e) {
      const why = moveReason(errText(e));
      failed = t(why.key, { detail: why.detail });
    } finally {
      moving = false;
    }
  }
</script>

<wa-dialog
  label={entry ? t("mv.title", { name: entry.name }) : ""}
  open={entry !== null}
  onwa-hide={(e: Event) => {
    // The copy to another drive is not left half done.
    if (e.target === e.currentTarget && moving) e.preventDefault();
  }}
  onwa-after-hide={(e: Event) => {
    if (e.target === e.currentTarget && entry) onclose(false);
  }}
>
  {#if entry}
    <p>{t("mv.text", { name: entry.name })}</p>
    <dl>
      <dt>{t("mv.from")}</dt>
      <dd>{from}</dd>
      <dt>{t("mv.to")}</dt>
      <dd>
        {#if folder}<span>{folder}</span>{/if}
        <wa-button size="s" appearance="outlined" disabled={moving} onclick={choose}>
          <span slot="start"><FolderOpen size={16} aria-hidden="true" /></span>{t("mv.choose")}
        </wa-button>
      </dd>
    </dl>
    {#if running}<wa-callout variant="warning">{t("mv.running", { name: entry.name })}</wa-callout>{/if}
    {#if failed}<wa-callout variant="danger" role="alert">{failed}</wa-callout>{/if}
  {/if}
  <div slot="footer" class="buttons">
    <wa-button appearance="outlined" disabled={moving} onclick={() => onclose(false)}>{t("common.cancel")}</wa-button>
    <wa-button variant="brand" disabled={!folder} loading={moving} onclick={move}>{t("mv.move")}</wa-button>
  </div>
</wa-dialog>

<style>
  p {
    margin: 0 0 var(--wa-space-m);
  }
  dl {
    display: grid;
    grid-template-columns: auto minmax(0, 1fr);
    gap: var(--wa-space-s) var(--wa-space-m);
    align-items: center;
    margin: 0 0 var(--wa-space-m);
  }
  dt {
    color: var(--wa-color-text-quiet);
  }
  dd {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--wa-space-xs);
    margin: 0;
    overflow-wrap: anywhere;
  }
  wa-callout {
    margin-top: var(--wa-space-s);
  }
  .buttons {
    display: flex;
    justify-content: flex-end;
    flex-wrap: wrap;
    gap: var(--wa-space-xs);
  }
</style>
