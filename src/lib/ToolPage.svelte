<script lang="ts">
  import {
    AppWindow,
    CircleStop,
    Play,
    RefreshCw,
    RotateCw,
    Trash,
    TriangleAlert,
    Unlink,
    X,
    Zap,
  } from "@lucide/svelte";
  import { api, describe, errText, type LiveSchema, type RemovePreview, type ShortcutStatus, type Tool } from "./api";
  import { hub, progressText, toast } from "./state.svelte";
  import { t, type Key } from "./i18n.svelte";
  import { blockedReason } from "./workshop-model";
  import Readme from "./Readme.svelte";
  import SettingsForm from "./SettingsForm.svelte";
  import WebPanel from "./WebPanel.svelte";
  import ToolFrame from "./ToolFrame.svelte";
  import EmbedPanel from "./EmbedPanel.svelte";
  import { launchedKey, needsRestartDialog, runningUnknown, systemUpdateOf, updateWithConsent, type SystemUpdate } from "./installed-apps";
  import SystemUpdateDialog from "./SystemUpdateDialog.svelte";
  import LaunchPanel from "./LaunchPanel.svelte";
  import LivePanel from "./LivePanel.svelte";
  import { asksHowToRemove, installHint, needsPassword, tuxhubInstalls } from "./install-state";
  import { INTEGRATIONS, canToggleWindow } from "./apps/integration";
  import { updateApp } from "./update";
  import type { RunState } from "./api";
  import type { MenuItem } from "./ToolMenu.svelte";
  import AppBackupCard from "./AppBackupCard.svelte";
  import PageShell from "./PageShell.svelte";
  import AdminPrompt from "./AdminPrompt.svelte";
  import { adminPrompts } from "./admin-prompts.svelte";
  import { isCancelled } from "./admin-prompt";
  import { itemKey } from "./backup-model";

  let {
    tool,
    shortcuts,
    knownUpdate = null,
    onchanged,
  }: {
    tool: Tool;
    shortcuts: ShortcutStatus | null;
    /** Newer version found by the background update check. */
    knownUpdate?: string | null;
    onchanged: () => void;
  } = $props();

  const id = $derived(tool.entry.id);
  const m = $derived(tool.manifest);
  const status = $derived(hub.status[id]);
  const progress = $derived(hub.progress[id]);
  const isLocal = $derived(tool.entry.source.type === "local");
  const source = $derived(tool.entry.source);
  /** Installed outside tuxhub, in the user's home: tuxhub can update and remove it. */
  const ownedExternal = $derived(source.type === "external" && source.user);
  const updatable = $derived(
    source.type === "github-release" ||
      source.type === "system-package" ||
      source.type === "flatpak" ||
      source.type === "distro-package" ||
      (ownedExternal && source.type === "external" && !!source.asset && !!tool.entry.repo),
  );
  const removable = $derived(source.type !== "external" || (ownedExternal && !!m.uninstall));
  /** The app is gone from the computer, or installed twice. */
  const hint = $derived(installHint(tool));
  /** A package of the distribution or an app tuxhub only starts: it can
   * leave tuxhub, but tuxhub neither installs nor uninstalls it. */
  const forgetOnly = $derived(!tuxhubInstalls(tool));
  /** Adopted apps can leave tuxhub without being uninstalled. */
  const askHow = $derived(asksHowToRemove(tool) && !forgetOnly);
  const webTool = $derived(!!m.web_url && !m.ui);
  const plainApp = $derived(tool.level === 0 && tool.can_launch);
  /** Runs on its own and offers its settings over the live interface. */
  const liveApp = $derived(m.live === true || (typeof m.live === "object" && m.live !== null));
  /** Live tool without its own interface: tuxhub shows the generic settings page. */
  const livePage = $derived(liveApp && !m.ui);
  let liveRunning = $state(false);
  /** Actions the running live application offers, shown in the tool menu. */
  let liveActions = $state<LiveSchema["actions"]>([]);
  let livePanel = $state<LivePanel>();
  /** An action of the live application is running. */
  let liveActing = $state(false);
  // Before rendering, so the page of another tool never starts with the
  // state of the previous one.
  $effect.pre(() => {
    liveRunning = tool.app_running;
  });
  /** Starts and quits a live application and notices when that happens elsewhere. */
  let launcher = $state<LaunchPanel>();
  let liveBusy = $state(false);
  /** Belongs on the desktop: tuxhub only starts and stops it. */
  const launchOnly = $derived(plainApp && m.embed === false);

  let busy = $state(false);
  let confirming = $state(false);
  /** What goes when the tool is uninstalled; null while it is checked. */
  let removal = $state<RemovePreview | null>(null);
  $effect(() => {
    if (!confirming) return;
    removal = null;
    api.toolRemovePreview(id).then(
      (p) => (removal = p),
      (e) => {
        confirming = false;
        toast(errText(e));
      },
    );
  });
  const removalBlocked = $derived(removal?.blocked ? blockedReason(removal.blocked) : null);

  // A dismissed notice stays hidden until the tool changes its text.
  const noticeKey = $derived(`notice-dismissed.${id}`);
  let dismissedNotice = $state<string | null>(null);
  $effect(() => {
    try {
      dismissedNotice = localStorage.getItem(noticeKey);
    } catch {
      dismissedNotice = null;
    }
  });
  function dismissNotice() {
    dismissedNotice = m.notice ?? null;
    try {
      if (m.notice) localStorage.setItem(noticeKey, m.notice);
    } catch {
      // Without storage the notice only hides until the page is shown again.
    }
  }
  /** Whether a standalone app is currently shown inside tuxhub. */
  let embedded = $state(false);

  let embedPanel = $state<EmbedPanel>();
  let webPanel = $state<WebPanel>();
  let update = $state<string | null>(null);

  /** A tool with its own page (or web page) fills the area and centres itself. */
  const framePage = $derived(hint !== "missing" && !livePage && (!!m.ui || !!m.web_url));
  const hasBar = $derived((updatable && !!update) || (livePage && !liveRunning));
  /** The app itself, and its README while no app window is shown in tuxhub. */
  const pageTabs = $derived([
    { id: "app", label: tool.entry.name },
    ...(tool.entry.repo && !embedded ? [{ id: "about", label: t("hub.about") }] : []),
  ]);
  let shownTab = $state("app");
  const pageTab = $derived(pageTabs.some((x) => x.id === shownTab) ? shownTab : "app");

  $effect(() => {
    void id;
    update = knownUpdate;
  });

  // A missing app has nothing to start or update until it is installed again.
  const canCheck = $derived(updatable && !update && !tool.missing);
  const canReconnect = $derived((plainApp && embedded) || webTool);

  async function run(fn: () => Promise<unknown>, ok?: string) {
    busy = true;
    try {
      await fn();
      if (ok) toast(ok, "info");
    } catch (e) {
      // A closed password prompt changes nothing and is no error.
      if (!isCancelled(e)) toast(errText(e));
    } finally {
      busy = false;
      onchanged();
    }
  }

  /** Starts the app inside tuxhub, in this page when it shows the app. */
  export async function startInHub() {
    if (embedPanel) await embedPanel.startInHub();
    else
      await api.embedStart(id, false).catch((e) => {
        if (needsRestartDialog(e)) throw t("embed.runningOutside.title", { name: tool.entry.name });
        throw runningUnknown(e) ? t("embed.runningUnknown", { name: tool.entry.name }) : e;
      });
  }

  /** The question before quitting a running app for an update. */
  let updateAsk = $state<{ state: RunState; answer: (yes: boolean) => void } | null>(null);

  function askUpdate(state: RunState): Promise<boolean> {
    return new Promise((answer) => (updateAsk = { state, answer }));
  }

  function answerUpdate(yes: boolean) {
    updateAsk?.answer(yes);
    updateAsk = null;
  }

  /** The question before an update that changes the system. */
  let systemAsk = $state<{ name: string; update: SystemUpdate; answer: (yes: boolean) => void } | null>(null);

  function askSystem(update: SystemUpdate): Promise<boolean> {
    return new Promise((resolve) => {
      systemAsk = {
        name: tool.entry.name,
        update,
        answer: (yes) => {
          systemAsk = null;
          resolve(yes);
        },
      };
    });
  }

  /** Installs or updates the tool; a system-wide update is confirmed first
   * (the page shows no progress while it asks), a running app is quit after
   * asking and started again. */
  function installUpdate(ok: string) {
    updateWithConsent(systemUpdateOf(tool), askSystem, async () => {
      await run(async () => {
        if (await updateApp(id, askUpdate, embedPanel ? () => embedPanel!.startInHub() : undefined)) {
          update = null;
          toast(ok, "info");
        }
      });
      return true;
    });
  }

  async function checkUpdate() {
    await run(async () => {
      update = await api.checkUpdate(id);
      if (!update) toast(t("tool.isUpToDate", { name: tool.entry.name }), "info");
    });
  }

  /** Whether the tool can open a window of its own. Apps with the window
   * toggle open it from there, so there is only one way. */
  const canOpenWindow = $derived((tool.can_launch || webTool) && !tool.missing && !canToggleWindow(tool));
  /** Whether something of the tool is running that "Quit" can end. */
  const canQuit = $derived((liveApp && liveRunning) || tool.running || (launchOnly && tool.app_running));

  /**
   * The tool's menu, which the sidebar shows next to the tool's name. Every
   * tool gets the same entries in the same order; what does not apply to a
   * tool is greyed out rather than left out, so the menus look alike.
   */
  export function menu(): { title: string[]; items: MenuItem[] } {
    const appActions = livePage && liveRunning ? liveActions : [];
    const items: MenuItem[] = [
      { value: "window", label: t("tool.openWindow"), icon: AppWindow, disabled: busy || liveBusy || !canOpenWindow },
      { value: "quit", label: t("app.quit"), icon: CircleStop, disabled: busy || liveBusy || !canQuit },
    ];
    for (const a of appActions.filter((a) => !a.danger)) {
      items.push({
        value: `live:${a.id}`,
        label: a.label,
        icon: Zap,
        disabled: liveActing,
        separated: a === appActions.find((x) => !x.danger),
      });
    }
    items.push(
      { value: "check", label: t("tool.checkUpdates"), icon: RefreshCw, disabled: busy || !canCheck, separated: true },
      { value: "reconnect", label: t("tool.reconnect"), icon: RotateCw, disabled: !canReconnect },
    );
    appActions
      .filter((a) => a.danger)
      .forEach((a, i) =>
        items.push({
          value: `live:${a.id}`,
          label: a.label,
          icon: TriangleAlert,
          danger: true,
          disabled: liveActing,
          separated: i === 0,
        }),
      );
    items.push({
      value: "remove",
      label: forgetOnly ? t("tool.forget") : isLocal ? t("tool.unlink") : t("tool.uninstall"),
      icon: isLocal ? Unlink : Trash,
      danger: true,
      disabled: busy || !removable,
      separated: !items.at(-1)?.danger,
    });
    // The header shows the state and version first, then where the tool comes from.
    const state = [tool.running || tool.app_running ? t("tool.running") : "", tool.version ?? ""]
      .filter(Boolean)
      .join(" · ");
    const kind = `${t(`source.${source.type}` as Key)} · ${t(INTEGRATIONS[tool.integration])}`;
    return { title: state ? [state, kind] : [kind], items };
  }

  export function select(value: string) {
    if (value.startsWith("live:")) livePanel?.runAction(value.slice(5));
    else if (value === "window") openWindow();
    else if (value === "quit") (livePage ? launcher?.quit() : run(() => (liveApp ? api.quit(id) : api.stop(id))));
    else if (value === "check") checkUpdate();
    else if (value === "reconnect") (webTool ? webPanel?.reconnect() : embedPanel?.reconnect());
    else if (value === "remove") confirming = true;
  }

  function openWindow() {
    if (webTool) webPanel?.openWindow();
    else if (plainApp && !launchOnly) embedPanel?.ownWindow();
    else if (livePage) launcher?.start();
    else
      run(async () => {
        const started = await api.launch(id);
        toast(t(launchedKey(started, "tool.started"), { name: tool.entry.name }), "info");
      });
  }

  function uninstall() {
    confirming = false;
    run(() => api.uninstall(id, removal?.packages ?? []), t("tool.removed", { name: tool.entry.name }));
  }

  /** Removes the tool from tuxhub only; the app stays on the computer. */
  function forget() {
    confirming = false;
    run(() => api.forget(id), t("tool.forgotten", { name: tool.entry.name }));
  }

  function hotkeyFor(action: string) {
    return shortcuts?.bindings.find((b) => b.tool === id && b.action === action)?.trigger;
  }
</script>

<!-- The sidebar already shows the tool's name, icon, state and version and
     holds its menu, so the page leaves the room to the tool. Buttons that need
     to be at hand sit in the tab bar. The heading stays for screen readers. -->
{#snippet bar()}
  {#if livePage && !liveRunning}
    <wa-button size="s" variant="brand" loading={liveBusy} onclick={() => launcher?.start()}>
      <span slot="start"><Play size={14} aria-hidden="true" /></span>
      {t("app.start")}
    </wa-button>
  {/if}
  {#if updatable && update}
    <wa-button
      size="s"
      variant="brand"
      appearance="outlined"
      loading={busy}
      onclick={() => installUpdate(t("tool.updatedTo", { version: update ?? "" }))}
    >
      {t("tool.updateTo", { version: update })}
    </wa-button>
  {/if}
{/snippet}

{#snippet notes()}
  {#if progress && busy}
    <div class="progress">
      <span class="small muted">
        {#if progress.stage === "package"}<AdminPrompt purposes={["packages-install"]} inline />{/if}
        {#if progress.stage !== "package" || adminPrompts.current?.purpose !== "packages-install"}
          {progressText(progress)}
        {/if}
      </span>
      <wa-progress-bar
        value={progress.fraction != null ? Math.round(progress.fraction * 100) : 0}
        indeterminate={progress.fraction == null}
        label={progressText(progress)}
      ></wa-progress-bar>
    </div>
  {/if}

  {#if hint === "missing"}
    <wa-callout variant="warning">
      <div class="hint">
        <span>{t("tool.missing", { name: tool.entry.name })}</span>
        <div class="hint-buttons">
          {#if !forgetOnly}
            <wa-button
              size="s"
              variant="brand"
              loading={busy}
              onclick={() => installUpdate(t("workshop.installedToast", { name: tool.entry.name }))}
            >
              {t("tool.install")}
            </wa-button>
          {/if}
          <wa-button size="s" appearance="outlined" disabled={busy} onclick={forget}>{t("tool.forget")}</wa-button>
        </div>
      </div>
    </wa-callout>
  {:else if hint === "duplicate"}
    <wa-callout variant="brand">
      <div class="hint">
        <span>{t("tool.duplicate", { name: tool.entry.name })}</span>
        <div class="hint-buttons">
          <wa-button
            size="s"
            variant="brand"
            loading={busy}
            onclick={() => run(() => api.removeCopy(id), t("tool.copyRemoved", { name: tool.entry.name }))}
          >
            {t("tool.removeCopy")}
          </wa-button>
          <wa-button size="s" appearance="outlined" disabled={busy} onclick={() => run(() => api.dismissDuplicate(id))}>
            {t("tool.keepBoth")}
          </wa-button>
        </div>
      </div>
    </wa-callout>
  {/if}

  {#if tool.autostart}
    <p class="small muted">{t("tool.autostartNote")}</p>
  {/if}

  {#if m.notice && dismissedNotice !== m.notice}
    <wa-callout variant="warning">
      <div class="notice">
        <span>{m.notice}</span>
        <wa-button appearance="plain" size="s" onclick={dismissNotice}>
          <X size={16} aria-hidden="true" />
          <span class="wa-visually-hidden">{t("common.dismiss")}</span>
        </wa-button>
      </div>
    </wa-callout>
  {/if}

  <!-- Tools with their own interface present their status themselves. -->
  {#if status?.text && !m.ui}
    <p class="status">{String(status.text)}</p>
  {/if}
{/snippet}

{#snippet backup()}
  {#if tool.adopted && !tool.missing}
    <AppBackupCard itemKey={itemKey(tool)} />
  {/if}
{/snippet}

{#snippet extra()}
  {@render backup()}
  {#if tool.version}
    <p class="muted footer">{tool.entry.name} {tool.version}</p>
  {/if}
{/snippet}

<h1 class="wa-visually-hidden">{tool.entry.name}</h1>
{#if livePage}
  <!-- Starts and quits the app and notices when that happens elsewhere. -->
  <LaunchPanel {tool} {onchanged} bind:this={launcher} bind:running={liveRunning} bind:busy={liveBusy} hidden />
{/if}
{#if framePage}
  <!-- A tool with its own page lays itself out like the hub's pages: the
       frame takes the whole width. -->
  <div class="frame-page">
    {#if hasBar}<div class="buttons">{@render bar()}</div>{/if}
    {@render notes()}
    {#if m.ui}
      <ToolFrame {id} title={tool.entry.name} ui={m.ui} live={liveApp} {onchanged} />
    {:else}
      <WebPanel {tool} bind:this={webPanel} />
    {/if}
    {@render backup()}
  </div>
{:else if livePage && liveRunning && hint !== "missing"}
  {#key id}
    <LivePanel
      {tool}
      bind:this={livePanel}
      bind:actions={liveActions}
      bind:acting={liveActing}
      onclosed={() => (liveRunning = false)}
      bar={hasBar ? bar : undefined}
      {notes}
      {extra}
    />
  {/key}
{:else}
  <PageShell tabs={pageTabs} active={pageTab} label={tool.entry.name} onselect={(tab) => (shownTab = tab)} bar={hasBar ? bar : undefined} wide={embedded}>
    {@render notes()}
    <section class:fill={embedded} hidden={pageTab !== "app"}>
      {#if hint === "missing"}
        <!-- Nothing to start or show until the app is installed again. -->
      {:else if livePage}
        <wa-card><p class="muted">{t("app.startToChange", { name: tool.entry.name })}</p></wa-card>
      {:else if (m.actions?.length ?? 0) > 0 || (m.settings?.length ?? 0) > 0}
        <wa-card>
          {#if m.actions?.length}
            <div class="actions">
              {#each m.actions as a (a.id)}
                <wa-button
                  variant={a.primary ? "brand" : "neutral"}
                  appearance={a.primary ? "accent" : "outlined"}
                  onclick={() => run(() => api.action(id, a.id))}
                >
                  {a.label}
                  {#if hotkeyFor(a.id)}<kbd slot="end">{hotkeyFor(a.id)}</kbd>{/if}
                </wa-button>
              {/each}
            </div>
          {/if}
          {#if m.settings?.length}
            <SettingsForm toolId={id} settings={m.settings} />
          {/if}
        </wa-card>
      {:else if launchOnly}
        <LaunchPanel {tool} {onchanged} />
      {:else if plainApp}
        <EmbedPanel {tool} {onchanged} bind:running={embedded} bind:this={embedPanel} />
      {:else}
        <wa-card>
          <p>{t("tool.noLauncher")}</p>
          <p class="muted">{describe(tool.entry)}</p>
        </wa-card>
      {/if}
    </section>
    {#if pageTab === "about" && tool.entry.repo}
      <section>
        <wa-card>
          <Readme repo={tool.entry.repo} />
        </wa-card>
      </section>
    {/if}
    {#if !embedded}{@render extra()}{/if}
  </PageShell>
{/if}

<wa-dialog
  label={askHow || forgetOnly
    ? t("tool.confirmRemove", { name: tool.entry.name })
    : t(isLocal ? "tool.confirmUnlink" : "tool.confirmUninstall", { name: tool.entry.name })}
  open={confirming}
  onwa-after-hide={(e: Event) => {
    if (e.target === e.currentTarget) confirming = false;
  }}
>
  {#if forgetOnly && !tool.missing}
    <p>{t("tool.forgetHint", { name: tool.entry.name })}</p>
  {:else if askHow}
    <p>{t("tool.adoptedHint", { name: tool.entry.name })}</p>
  {:else}
    <p>{t(isLocal ? "tool.unlinkHint" : "tool.uninstallHint")}</p>
  {/if}
  {#if needsPassword(tool) && !tool.missing && !forgetOnly}
    <p class="muted">{t("tool.passwordHint")}</p>
  {/if}
  {#if !forgetOnly && removalBlocked}
    <wa-callout variant="warning">
      {t("rm.blocked", { name: tool.entry.name, reason: t(removalBlocked.key, removalBlocked.vars) })}
    </wa-callout>
  {:else if !forgetOnly && removal?.packages.length}
    <p>{t("rm.packages", { count: removal.packages.length })}: <code>{removal.packages.join(" ")}</code></p>
  {/if}
  <div slot="footer" class="dialog-buttons">
    <wa-button appearance="outlined" onclick={() => (confirming = false)}>{t("common.cancel")}</wa-button>
    {#if forgetOnly}
      <wa-button variant="danger" onclick={forget}>{t("tool.forget")}</wa-button>
    {:else if askHow}
      <wa-button appearance="outlined" onclick={forget}>{t("tool.forgetOnly")}</wa-button>
      <wa-button variant="danger" disabled={!removal || !!removalBlocked} onclick={uninstall}>{t("tool.uninstallFromPc")}</wa-button>
    {:else}
      <wa-button variant="danger" disabled={!removal || !!removalBlocked} onclick={uninstall}>
        {isLocal ? t("tool.unlink") : t("tool.uninstall")}
      </wa-button>
    {/if}
  </div>
</wa-dialog>

<SystemUpdateDialog ask={systemAsk} />

<wa-dialog
  label={t("update.confirmTitle", { name: tool.entry.name })}
  open={updateAsk !== null}
  onwa-after-hide={(e: Event) => {
    if (e.target === e.currentTarget && updateAsk) answerUpdate(false);
  }}
>
  <p>
    {updateAsk?.state === "unknown"
      ? t("update.maybeRunning", { name: tool.entry.name })
      : t("update.running", { name: tool.entry.name })}
  </p>
  <div slot="footer" class="dialog-buttons">
    <wa-button appearance="outlined" onclick={() => answerUpdate(false)}>{t("common.cancel")}</wa-button>
    <wa-button variant="brand" onclick={() => answerUpdate(true)}>{t("update.quitAndUpdate")}</wa-button>
  </div>
</wa-dialog>

<style>
  .notice {
    display: flex;
    align-items: flex-start;
    gap: var(--wa-space-s);
  }
  .notice span {
    flex: 1;
  }
  .hint {
    display: flex;
    align-items: center;
    gap: var(--wa-space-s);
    flex-wrap: wrap;
  }
  .hint span {
    flex: 1 1 16rem;
  }
  .hint-buttons {
    display: flex;
    gap: var(--wa-space-xs);
    flex-wrap: wrap;
  }
  .frame-page {
    flex: 1;
    display: flex;
    flex-direction: column;
    gap: var(--tuxhub-card-gap);
    min-height: 0;
    padding: var(--tuxhub-page-margin);
  }
  section {
    display: flex;
    flex-direction: column;
    gap: var(--tuxhub-card-gap);
  }
  section.fill {
    flex: 1;
    min-height: 0;
  }
  .footer {
    font-size: var(--wa-font-size-xs);
  }
  @media (max-width: 860px) {
    .frame-page {
      padding: var(--wa-space-m);
    }
  }
  .buttons {
    display: flex;
    align-items: center;
    gap: var(--wa-space-2xs);
    flex-wrap: wrap;
    margin-inline-start: auto;
  }
  .progress {
    display: grid;
    gap: var(--wa-space-2xs);
  }
  .status {
    font-weight: var(--wa-font-weight-semibold);
  }
  .actions {
    display: flex;
    gap: var(--wa-space-xs);
    flex-wrap: wrap;
    margin-bottom: var(--wa-space-s);
  }
  .actions kbd {
    margin-inline-start: var(--wa-space-2xs);
  }
  .dialog-buttons {
    display: flex;
    justify-content: flex-end;
    flex-wrap: wrap;
    gap: var(--wa-space-xs);
  }
</style>
