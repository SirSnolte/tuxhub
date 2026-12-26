<script lang="ts">
  // Restore from a backup: file and password, then the preview to untick what should not come
  // back, then the progress list and the report. A backup of the current state is taken first,
  // so a restore is undone by restoring that one (no confirmation dialog).
  import { listen } from "@tauri-apps/api/event";
  import { onDestroy } from "svelte";
  import { backupApi, backupErr, type Preview, type Task } from "./backup-api";
  import { initialChoice, summary, type Choice, type TreeItem } from "./backup-model";
  import BackupTree from "./BackupTree.svelte";
  import AdminPrompt from "./AdminPrompt.svelte";
  import PageShell from "./PageShell.svelte";
  import { i18n, t, tCode } from "./i18n.svelte";
  import { valueOf } from "./wa";

  let { file = null, onclose }: { file?: string | null; onclose: () => void } = $props();

  let path = $state("");
  let password = $state("");
  let opening = $state(false);
  let failed = $state("");
  let preview = $state<Preview | null>(null);
  let choice = $state<Choice>({});
  let found = $state<Record<string, string>>({});
  let tasks = $state<Task[] | null>(null);
  let running = $state(false);
  let starting = $state(false);
  let finding = $state<TreeItem | null>(null);
  let query = $state("");
  let results = $state<[string, string][] | null>(null);
  let searching = $state(false);

  // A new dropped file starts over.
  $effect(() => {
    if (file) {
      path = file;
      preview = null;
      tasks = null;
      failed = "";
    }
  });

  const unlisteners = [
    listen<Task>("backup-progress", (e) => {
      if (!tasks) return;
      tasks = tasks.map((x) => (x.key === e.payload.key && x.kind === e.payload.kind ? e.payload : x));
    }),
    listen<Task[] | unknown>("backup-restore-finished", (e) => {
      running = false;
      if (Array.isArray(e.payload)) tasks = e.payload as Task[];
      else failed = backupErr(e.payload);
    }),
  ];
  onDestroy(() => {
    for (const u of unlisteners) u.then((f) => f());
  });

  async function open() {
    opening = true;
    failed = "";
    try {
      preview = await backupApi.open(path.trim(), password, i18n.locale);
      password = "";
      choice = initialChoice(items);
      found = {};
    } catch (e) {
      failed = backupErr(e);
    } finally {
      opening = false;
    }
  }

  const items = $derived<TreeItem[]>(
    preview
      ? preview.items.map((i) => ({
          ...i,
          plan: found[i.key] ? { kind: "flatpak", id: found[i.key] } : i.plan,
          badges: found[i.key] ? i.badges.filter((b) => b !== "find") : i.badges,
        }))
      : [],
  );
  const counts = $derived(summary(items, choice));

  async function start() {
    starting = true;
    failed = "";
    try {
      tasks = await backupApi.restore(choice, found, i18n.locale);
      running = true;
    } catch (e) {
      failed = backupErr(e);
    } finally {
      starting = false;
    }
  }

  async function retry(skip: string[] = []) {
    failed = "";
    try {
      tasks = await backupApi.retry(skip);
      running = true;
    } catch (e) {
      failed = backupErr(e);
    }
  }

  async function close() {
    await backupApi.close().catch(() => {});
    onclose();
  }

  async function search() {
    searching = true;
    try {
      results = await backupApi.find(query);
    } catch (e) {
      failed = backupErr(e);
      results = [];
    } finally {
      searching = false;
    }
  }

  function startFind(item: TreeItem) {
    finding = item;
    query = (preview?.items.find((i) => i.key === item.key)?.search ?? item.name).slice(0, 60);
    results = null;
    search();
  }

  function use(id: string) {
    if (!finding) return;
    const key = finding.key;
    found = { ...found, [key]: id };
    choice = { ...choice, [key]: choice[key] ?? [] };
    finding = null;
  }

  function stateText(task: Task): string {
    const s = t(`restore.state.${task.state}` as Parameters<typeof t>[0]);
    if (task.state === "skipped") return `${s}: ${tCode(`restore.reason.${task.reason}`, task.reason)}`;
    if (task.state === "failed") return `${s}: ${task.message}`;
    return s;
  }

  const tagVariant: Record<string, string> = {
    done: "success",
    failed: "danger",
    "needs-close": "warning",
    skipped: "neutral",
    installing: "brand",
    writing: "brand",
    waiting: "neutral",
  };
  const openTasks = $derived(tasks?.filter((x) => ["failed", "needs-close", "waiting"].includes(x.state)) ?? []);
  const needsClose = $derived(tasks?.filter((x) => x.state === "needs-close") ?? []);
  const date = $derived(
    preview ? new Intl.DateTimeFormat(i18n.locale, { dateStyle: "long", timeStyle: "short" }).format(new Date(preview.created)) : "",
  );
</script>

<PageShell tabs={[{ id: "restore", label: t("restore.title") }]} active="restore" label={t("restore.title")}>
  <h1 class="wa-visually-hidden">{t("restore.title")}</h1>

  {#if failed}
    <wa-callout variant="danger">{failed}</wa-callout>
  {/if}

  {#if tasks}
    <wa-card>
      <h2>{running ? t("restore.progress") : openTasks.length ? t("restore.doneIssues") : t("restore.done")}</h2>
      {#if running}
        <wa-progress-bar indeterminate></wa-progress-bar>
        <AdminPrompt purposes={["restore-packages"]} />
      {/if}
      <ul class="tasks" aria-live="polite">
        {#each tasks as task (task.key + task.kind)}
          <li>
            <span class="what">
              <span class="name">{task.key === "hub" ? "tuxhub" : task.name}</span>
              <span class="muted small">{t(`restore.kind.${task.kind}` as Parameters<typeof t>[0])}</span>
            </span>
            <span class="state">
              {#if task.state === "installing" || task.state === "writing"}<wa-spinner></wa-spinner>{/if}
              <wa-tag size="small" variant={tagVariant[task.state]}>{stateText(task)}</wa-tag>
            </span>
            {#if task.state === "needs-close"}
              <p class="small note">{t("restore.needsClose", { name: task.name })}</p>
            {/if}
            {#each task.notes as n (n)}<p class="small muted note">{n}</p>{/each}
          </li>
        {/each}
      </ul>
      <div class="buttons">
        {#if running}
          <wa-button appearance="outlined" onclick={() => backupApi.cancel()}>{t("restore.cancel")}</wa-button>
        {:else}
          {#if needsClose.length}
            <wa-button appearance="outlined" onclick={() => retry(needsClose.map((x) => x.key))}>{t("restore.skipSettings")}</wa-button>
          {/if}
          {#if openTasks.length}
            <wa-button appearance="outlined" onclick={() => retry()}>{t("restore.retry")}</wa-button>
          {/if}
          <wa-button variant="brand" onclick={close}>{t("restore.close")}</wa-button>
        {/if}
      </div>
    </wa-card>
  {:else if preview}
    <wa-card>
      <p class="muted">
        {t("restore.from", { host: preview.source_host, os: preview.source_os === "windows" ? "Windows" : "Linux", date, version: preview.hub })}
      </p>
      <p class="small">{t("restore.choose")}</p>
      {#if items.some((i) => i.groups.some((g) => g.badges?.includes("can-start-programs")))}
        <wa-callout variant="warning" size="small">{t("restore.canStart")}</wa-callout>
      {/if}
      <BackupTree {items} bind:choice {found} sizes={true} onfind={startFind} />
    </wa-card>
    <div class="footer">
      <p class="muted small">{t("restore.undoHint")}</p>
      <div class="bar">
        <span>{t("restore.summary", counts)}</span>
        <span class="buttons">
          <wa-button appearance="outlined" onclick={close}>{t("common.cancel")}</wa-button>
          <wa-button variant="brand" loading={starting} disabled={Object.keys(choice).length === 0} onclick={start}>
            {t("restore.start")}
          </wa-button>
        </span>
      </div>
    </div>
  {:else}
    <wa-card>
      <form
        class="open"
        onsubmit={(e) => {
          e.preventDefault();
          open();
        }}
      >
        <p class="muted">{t("restore.intro")}</p>
        <wa-input
          label={t("restore.file")}
          spellcheck="false"
          autocomplete="off"
          placeholder="/path/to/tuxhub-backup-….tuxhub-backup"
          value={path}
          oninput={(e: Event) => (path = valueOf(e))}
        ></wa-input>
        <wa-input
          type="password"
          password-toggle
          label={t("backup.passwordAsk")}
          autocomplete="current-password"
          value={password}
          oninput={(e: Event) => (password = valueOf(e))}
        ></wa-input>
        <div class="buttons">
          <wa-button appearance="outlined" onclick={close}>{t("common.cancel")}</wa-button>
          <wa-button type="submit" variant="brand" loading={opening} disabled={!path.trim() || !password}>{t("restore.open")}</wa-button>
        </div>
      </form>
    </wa-card>
  {/if}
</PageShell>

<wa-dialog
  label={finding ? t("restore.findTitle", { name: finding.name }) : ""}
  open={finding !== null}
  onwa-after-hide={(e: Event) => {
    if (e.target === e.currentTarget) finding = null;
  }}
>
  <p class="small muted">{t("restore.findHint")}</p>
  <form
    class="find"
    onsubmit={(e) => {
      e.preventDefault();
      search();
    }}
  >
    <wa-input aria-label={t("restore.find")} value={query} oninput={(e: Event) => (query = valueOf(e))}></wa-input>
    <wa-button type="submit" appearance="outlined" loading={searching}>{t("restore.find")}</wa-button>
  </form>
  {#if results}
    {#if results.length === 0}
      <p class="muted">{t("restore.findNone")}</p>
    {:else}
      <ul class="results">
        {#each results as [id, name] (id)}
          <li>
            <span><span class="name">{name}</span> <code class="small muted">{id}</code></span>
            <wa-button size="small" appearance="outlined" onclick={() => use(id)}>{t("restore.findUse")}</wa-button>
          </li>
        {/each}
      </ul>
    {/if}
  {/if}
  <wa-button slot="footer" appearance="outlined" onclick={() => (finding = null)}>{t("common.cancel")}</wa-button>
</wa-dialog>

<style>
  h2 {
    font-size: var(--wa-font-size-m);
  }
  .open {
    display: grid;
    gap: var(--wa-space-m);
  }
  .buttons {
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: var(--wa-space-xs);
  }
  /* The primary action stays in reach at the bottom of the page. */
  .footer {
    position: sticky;
    bottom: 0;
    display: grid;
    gap: var(--wa-space-xs);
    padding: var(--wa-space-m);
    background: var(--wa-color-surface-default);
    border: var(--wa-border-width-s) solid var(--wa-color-surface-border);
    border-radius: var(--wa-border-radius-l);
    box-shadow: var(--wa-shadow-m);
  }
  .footer p {
    margin: 0;
  }
  .bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--wa-space-s);
    font-weight: var(--wa-font-weight-semibold);
  }
  .tasks,
  .results {
    list-style: none;
    margin: var(--wa-space-s) 0;
    padding: 0;
  }
  .tasks li,
  .results li {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--wa-space-2xs) var(--wa-space-s);
    padding-block: var(--wa-space-xs);
  }
  .tasks li + li,
  .results li + li {
    border-top: var(--wa-border-width-s) solid var(--wa-color-surface-border);
  }
  .what {
    display: flex;
    flex-wrap: wrap;
    gap: var(--wa-space-xs);
    align-items: baseline;
  }
  .name {
    font-weight: var(--wa-font-weight-semibold);
  }
  .state {
    display: flex;
    align-items: center;
    gap: var(--wa-space-xs);
  }
  .note {
    flex-basis: 100%;
    margin: 0;
  }
  .find {
    display: flex;
    gap: var(--wa-space-xs);
    margin-block: var(--wa-space-s);
  }
  .find wa-input {
    flex: 1;
  }
</style>
