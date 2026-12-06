<script lang="ts">
  // "Back up now": the tree of everything tuxhub can back up, with sizes and the total at the
  // bottom. Asks for the password only when the system has no keyring.
  import { backupApi, backupErr, type PlanItem } from "./backup-api";
  import { chosenBytes, formatBytes, groupLabel, initialChoice, type Choice, type TreeItem } from "./backup-model";
  import BackupTree from "./BackupTree.svelte";
  import { i18n, t } from "./i18n.svelte";
  import { toast } from "./state.svelte";
  import { valueOf } from "./wa";

  let { open, askPassword, onclose }: { open: boolean; askPassword: boolean; onclose: (done: boolean) => void } = $props();

  let items = $state<TreeItem[] | null>(null);
  let choice = $state<Choice>({});
  let failed = $state("");
  let busy = $state(false);
  let password = $state("");

  function toTree(p: PlanItem): TreeItem {
    const badges: string[] = [];
    if (p.error) badges.push("unreachable");
    if (p.kind === "app" && p.groups.length === 0) badges.push("settings-not-known");
    return {
      key: p.key,
      kind: p.kind,
      name: p.name,
      version: p.version,
      selected: true,
      badges,
      groups: p.groups.map((g) => ({
        id: g.id,
        label: groupLabel(g, i18n.locale),
        description: g.description ? groupLabel({ id: "", label: g.description }, i18n.locale) : undefined,
        selected: g.default && !g.error,
        disabled: g.error ? "unreachable" : undefined,
        bytes: g.bytes,
        files: g.files,
      })),
    };
  }

  async function load() {
    items = null;
    failed = "";
    password = "";
    try {
      const plan = await backupApi.planCreate(i18n.locale);
      items = plan.map(toTree);
      choice = initialChoice(items);
    } catch (e) {
      failed = backupErr(e);
    }
  }

  $effect(() => {
    if (open) load();
  });

  const total = $derived(items ? chosenBytes(items, choice) : 0);

  async function create() {
    busy = true;
    try {
      const c = await backupApi.create(i18n.locale, choice, askPassword ? password : null);
      const name = c.path.split(/[\\/]/).pop() ?? c.path;
      toast(t(c.warnings ? "backup.createdWarnings" : "backup.created", { name }), c.warnings ? "error" : "info");
      onclose(true);
    } catch (e) {
      failed = backupErr(e);
    } finally {
      busy = false;
    }
  }
</script>

<wa-dialog
  label={t("backup.choose")}
  {open}
  style="--width: min(46rem, 100vw - 2rem)"
  onwa-after-hide={(e: Event) => {
    if (e.target === e.currentTarget && !busy) onclose(false);
  }}
>
  {#if failed}
    <wa-callout variant="danger">{failed}</wa-callout>
  {/if}
  {#if !items && !failed}
    <div class="loading" aria-busy="true">
      <p class="muted"><wa-spinner></wa-spinner> {t("backup.loading")}</p>
      {#each { length: 4 }, i (i)}<wa-skeleton effect="sheen"></wa-skeleton>{/each}
    </div>
  {:else if items}
    <BackupTree {items} bind:choice />
    {#if askPassword}
      <wa-input
        class="password"
        type="password"
        password-toggle
        label={t("backup.passwordAsk")}
        autocomplete="current-password"
        value={password}
        oninput={(e: Event) => (password = valueOf(e))}
      ></wa-input>
    {/if}
  {/if}
  <div slot="footer" class="footer">
    <span class="muted">{t("backup.total", { size: formatBytes(total, i18n.locale) })}</span>
    <span class="buttons">
      <wa-button appearance="outlined" disabled={busy} onclick={() => onclose(false)}>{t("common.cancel")}</wa-button>
      <wa-button
        variant="brand"
        loading={busy}
        disabled={!items || Object.keys(choice).length === 0 || (askPassword && password.length === 0)}
        onclick={create}
      >
        {busy ? t("backup.running") : t("backup.now")}
      </wa-button>
    </span>
  </div>
</wa-dialog>

<style>
  .loading {
    display: grid;
    gap: var(--wa-space-m);
  }
  .loading p {
    display: flex;
    align-items: center;
    gap: var(--wa-space-xs);
  }
  .loading wa-skeleton {
    height: 1.5em;
  }
  .password {
    margin-top: var(--wa-space-m);
  }
  .footer {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--wa-space-s);
    width: 100%;
  }
  .buttons {
    display: flex;
    flex-wrap: wrap;
    gap: var(--wa-space-xs);
  }
</style>
