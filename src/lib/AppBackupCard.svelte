<script lang="ts">
  // "Also back up…" on the page of an app: folders of the app (for example saves) that go into
  // every backup as their own group. Typed or dropped on the card; only inside the home folder.
  import { X } from "@lucide/svelte";
  import { backupApi, backupErr } from "./backup-api";
  import { LARGE_FOLDER, formatBytes } from "./backup-model";
  import { dropState, dropTarget } from "./drop.svelte";
  import { i18n, t } from "./i18n.svelte";
  import { toast } from "./state.svelte";
  import { valueOf } from "./wa";

  let { itemKey }: { itemKey: string } = $props();

  let folders = $state<string[]>([]);
  let path = $state("");
  let adding = $state(false);
  let warning = $state("");
  let card = $state<HTMLElement>();

  $effect(() => {
    const key = itemKey;
    backupApi
      .settings()
      .then((s) => (folders = s.custom[key] ?? []))
      .catch(() => (folders = []));
  });

  async function add(p: string) {
    if (!p.trim()) return;
    adding = true;
    warning = "";
    try {
      const added = await backupApi.addFolder(itemKey, p.trim());
      if (!folders.includes(added.pattern)) folders = [...folders, added.pattern];
      path = "";
      if (added.bytes >= LARGE_FOLDER) warning = t("appbackup.large", { size: formatBytes(added.bytes, i18n.locale) });
      toast(t("appbackup.added", { folder: shown(added.pattern) }), "info");
    } catch (e) {
      toast(backupErr(e));
    } finally {
      adding = false;
    }
  }

  async function remove(pattern: string) {
    try {
      await backupApi.removeFolder(itemKey, pattern);
      folders = folders.filter((f) => f !== pattern);
    } catch (e) {
      toast(backupErr(e));
    }
  }

  /** `{home}/Games/saves` -> `~/Games/saves`. */
  function shown(pattern: string): string {
    return pattern.replace(/^\{home\}/, "~");
  }
</script>

<wa-card>
  <div
    class="drop"
    class:over={dropState.target === card}
    bind:this={card}
    use:dropTarget={{ accepts: (p) => p.length === 1 && !p[0].endsWith(".tuxhub-backup"), drop: (p) => add(p[0]) }}
  >
    <h2>{t("appbackup.title")}</h2>
    <p class="muted small">{t("appbackup.hint")}</p>
    {#if folders.length}
      <ul>
        {#each folders as f (f)}
          <li>
            <code>{shown(f)}</code>
            <wa-button appearance="plain" size="small" onclick={() => remove(f)}>
              <X size={16} aria-hidden="true" />
              <span class="wa-visually-hidden">{t("appbackup.remove", { folder: shown(f) })}</span>
            </wa-button>
          </li>
        {/each}
      </ul>
    {/if}
    {#if warning}<wa-callout variant="warning" size="small">{warning}</wa-callout>{/if}
    <form
      class="row"
      onsubmit={(e) => {
        e.preventDefault();
        add(path);
      }}
    >
      <wa-input
        aria-label={t("appbackup.add")}
        placeholder="~/…"
        spellcheck="false"
        autocomplete="off"
        value={path}
        oninput={(e: Event) => (path = valueOf(e))}
      ></wa-input>
      <wa-button type="submit" appearance="outlined" loading={adding} disabled={!path.trim()}>{t("appbackup.add")}</wa-button>
    </form>
  </div>
</wa-card>

<style>
  h2 {
    font-size: var(--wa-font-size-m);
  }
  .drop {
    display: grid;
    gap: var(--wa-space-s);
    border-radius: var(--wa-border-radius-m);
    outline: 2px dashed transparent;
    outline-offset: var(--wa-space-xs);
  }
  .drop.over {
    outline-color: var(--wa-color-brand-border-normal);
  }
  ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  li {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--wa-space-s);
  }
  .row {
    display: flex;
    flex-wrap: wrap;
    gap: var(--wa-space-xs);
  }
  .row wa-input {
    flex: 1 1 12rem;
  }
</style>
