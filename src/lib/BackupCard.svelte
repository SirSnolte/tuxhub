<script lang="ts">
  // Settings → Backup: status of the last backup, "Back up now", Restore…, the schedule, the
  // folder (typed or dropped on the card) and the password in the system keyring.
  import { listen } from "@tauri-apps/api/event";
  import { onDestroy } from "svelte";
  import { backupApi, backupErr, type BackupSettings, type BackupStatus, type Frequency } from "./backup-api";
  import { formatBytes } from "./backup-model";
  import BackupCreateDialog from "./BackupCreateDialog.svelte";
  import { dropTarget, dropState } from "./drop.svelte";
  import { i18n, t } from "./i18n.svelte";
  import { toast } from "./state.svelte";
  import { valueOf } from "./wa";

  let { onrestore }: { onrestore: () => void } = $props();

  let status = $state<BackupStatus | null>(null);
  let settings = $state<BackupSettings | null>(null);
  let folder = $state("");
  let creating = $state(false);
  let changing = $state(false);
  let pw1 = $state("");
  let pw2 = $state("");
  let pwError = $state("");
  let saving = $state(false);
  let card = $state<HTMLElement>();

  async function refresh() {
    try {
      [status, settings] = await Promise.all([backupApi.status(), backupApi.settings()]);
      folder = settings.folder ?? "";
    } catch (e) {
      toast(backupErr(e));
    }
  }
  refresh();
  const unlisten = listen("backup-status", () => backupApi.status().then((s) => (status = s)));
  onDestroy(() => unlisten.then((f) => f()));

  async function save(next: BackupSettings) {
    try {
      await backupApi.setSettings(next);
      settings = next;
      status = await backupApi.status();
    } catch (e) {
      toast(backupErr(e));
    }
  }

  function setFolder(path: string) {
    if (!settings || !path.trim()) return;
    save({ ...settings, folder: path.trim() });
  }

  async function savePassword() {
    pwError = "";
    saving = true;
    try {
      await backupApi.setPassword(pw1, pw2);
      pw1 = pw2 = "";
      changing = false;
      toast(t("backup.passwordSaved"), "info");
      status = await backupApi.status();
    } catch (e) {
      pwError = backupErr(e);
    } finally {
      saving = false;
    }
  }

  function when(iso: string | null | undefined): string {
    if (!iso) return "";
    return new Intl.DateTimeFormat(i18n.locale, { dateStyle: "medium", timeStyle: "short" }).format(new Date(iso));
  }

  const weekdays = $derived(
    Array.from({ length: 7 }, (_, i) => ({
      n: i + 1,
      // 2024-01-01 was a Monday.
      name: new Intl.DateTimeFormat(i18n.locale, { weekday: "long" }).format(new Date(2024, 0, 1 + i)),
    })),
  );
  const variant = $derived(
    status?.last?.outcome === "ok" ? "success" : status?.last?.outcome === "warnings" ? "warning" : "danger",
  );
  // Without a keyring, every backup asks for the password.
  const askPassword = $derived(!!status && !status.keyring);
  const canBackUp = $derived(!!status && status.folder_available && (status.password_set || !status.keyring));
</script>

<wa-card>
  <div
    class="drop"
    class:over={dropState.target === card}
    bind:this={card}
    use:dropTarget={{ accepts: (p) => p.length === 1 && !p[0].endsWith(".tuxhub-backup"), drop: (p) => setFolder(p[0]) }}
  >
    <h2>{t("backup.title")}</h2>
    <p class="muted small">{t("backup.intro")}</p>
    {#if !status || !settings}
      <div class="loading" aria-busy="true">
        {#each { length: 3 }, i (i)}<wa-skeleton effect="sheen"></wa-skeleton>{/each}
      </div>
    {:else}
      <dl class="status">
        <dt>{t("backup.last")}</dt>
        <dd>
          {#if status.last}
            <wa-tag size="small" variant={variant}>{t(`backup.outcome.${status.last.outcome}`)}</wa-tag>
            {when(status.last.time)}{#if status.last.bytes}, {formatBytes(status.last.bytes, i18n.locale)}{/if}
            {#if status.last.automatic}<span class="muted">({t("backup.automatic")})</span>{/if}
            {#if status.last.code}<span class="muted small">{backupErr({ code: status.last.code, message: status.last.code })}</span>{/if}
          {:else}
            <span class="muted">{t("backup.never")}</span>
          {/if}
        </dd>
        {#if status.next}
          <dt>{t("backup.next")}</dt>
          <dd>{when(status.next)}</dd>
        {/if}
      </dl>

      {#if !status.keyring}
        <wa-callout variant="warning">{t("backup.noKeyring")}</wa-callout>
      {/if}

      <form
        class="row"
        onsubmit={(e) => {
          e.preventDefault();
          setFolder(folder);
        }}
      >
        <wa-input
          label={t("backup.folder")}
          spellcheck="false"
          autocomplete="off"
          value={folder}
          oninput={(e: Event) => (folder = valueOf(e))}
        ></wa-input>
        <wa-button type="submit" appearance="outlined" disabled={!folder.trim() || folder === settings.folder}>
          {t("backup.folderSave")}
        </wa-button>
      </form>
      <p class="muted small hint">{t("backup.folderHint")}</p>
      {#if settings.folder && !status.folder_available}
        <wa-callout variant="warning">{t("backup.folderMissing")}</wa-callout>
      {/if}

      <wa-radio-group
        label={t("backup.schedule")}
        orientation="horizontal"
        value={settings.frequency}
        onchange={(e: Event) => settings && save({ ...settings, frequency: valueOf(e) as Frequency })}
      >
        <wa-radio value="off">{t("backup.off")}</wa-radio>
        <wa-radio value="daily">{t("backup.daily")}</wa-radio>
        <wa-radio value="weekly">{t("backup.weekly")}</wa-radio>
      </wa-radio-group>
      {#if settings.frequency !== "off"}
        <div class="row">
          <wa-input
            class="time"
            type="time"
            label={t("backup.time")}
            value={settings.time}
            onchange={(e: Event) => settings && save({ ...settings, time: valueOf(e) })}
          ></wa-input>
          {#if settings.frequency === "weekly"}
            <wa-select
              label={t("backup.weekday")}
              value={String(settings.weekday)}
              onchange={(e: Event) => settings && save({ ...settings, weekday: Number(valueOf(e)) })}
            >
              {#each weekdays as d (d.n)}<wa-option value={String(d.n)}>{d.name}</wa-option>{/each}
            </wa-select>
          {/if}
        </div>
        <p class="muted small">{t("backup.scheduleHint")}</p>
      {/if}

      {#if status.keyring}<h3>{t("backup.password")}</h3>{/if}
      {#if status.password_set && !changing}
        <p class="small">{t("backup.passwordSet")}</p>
        <div><wa-button size="small" appearance="outlined" onclick={() => (changing = true)}>{t("backup.passwordChange")}</wa-button></div>
      {:else if status.keyring}
        <form
          class="password"
          onsubmit={(e) => {
            e.preventDefault();
            savePassword();
          }}
        >
          <p class="muted small">{t("backup.passwordHint")}</p>
          <wa-input
            type="password"
            password-toggle
            label={t("backup.passwordNew")}
            autocomplete="new-password"
            value={pw1}
            oninput={(e: Event) => (pw1 = valueOf(e))}
          ></wa-input>
          <wa-input
            type="password"
            password-toggle
            label={t("backup.passwordRepeat")}
            autocomplete="new-password"
            value={pw2}
            oninput={(e: Event) => (pw2 = valueOf(e))}
          ></wa-input>
          {#if pwError}<wa-callout variant="danger" size="small">{pwError}</wa-callout>{/if}
          <div class="buttons">
            {#if status.password_set}
              <wa-button appearance="outlined" onclick={() => (changing = false)}>{t("common.cancel")}</wa-button>
            {/if}
            <wa-button type="submit" variant="brand" appearance="outlined" loading={saving} disabled={!pw1 || !pw2}>
              {t("backup.passwordSave")}
            </wa-button>
          </div>
        </form>
      {/if}

      <div class="buttons actions">
        <wa-button variant="brand" disabled={!canBackUp || status.running} loading={status.running} onclick={() => (creating = true)}>
          {t("backup.now")}
        </wa-button>
        <wa-button appearance="outlined" onclick={onrestore}>{t("backup.restore")}</wa-button>
      </div>
    {/if}
  </div>
</wa-card>

<BackupCreateDialog
  open={creating}
  {askPassword}
  onclose={(done) => {
    creating = false;
    if (done) refresh();
  }}
/>

<style>
  h2 {
    font-size: var(--wa-font-size-m);
  }
  h3 {
    font-size: var(--wa-font-size-s);
    margin: var(--wa-space-s) 0 0;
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
  .status {
    display: grid;
    grid-template-columns: auto 1fr;
    gap: var(--wa-space-2xs) var(--wa-space-m);
    margin: 0;
  }
  .status dt {
    color: var(--wa-color-text-quiet);
  }
  .status dd {
    margin: 0;
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--wa-space-2xs);
  }
  .row {
    display: flex;
    flex-wrap: wrap;
    align-items: flex-end;
    gap: var(--wa-space-xs);
  }
  .row wa-input {
    flex: 1 1 14rem;
  }
  .row wa-input.time {
    flex: 0 1 10rem;
  }
  .hint {
    margin: calc(-1 * var(--wa-space-2xs)) 0 0;
  }
  .password {
    display: grid;
    gap: var(--wa-space-s);
  }
  .buttons {
    display: flex;
    flex-wrap: wrap;
    gap: var(--wa-space-xs);
  }
  .actions {
    padding-top: var(--wa-space-s);
  }
  .loading {
    display: grid;
    gap: var(--wa-space-m);
  }
  .loading wa-skeleton {
    height: 1.25em;
  }
</style>
