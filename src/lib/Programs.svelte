<script lang="ts">
  // "Programs" of the System page: every installed program with all that can
  // be done with it, what runs now with its load, and what is watched. The
  // tabs above and the page of a single program come from Systems.
  import { onMount } from "svelte";
  import { ChevronDown, Plus, Sparkles } from "@lucide/svelte";
  import { api, errText } from "./api";
  import { allEntries } from "./apps.svelte";
  import { isBackupPath } from "./backup-model";
  import { dropTarget } from "./drop.svelte";
  import { t } from "./i18n.svelte";
  import { toast } from "./state.svelte";
  import { SYSTEM_ID } from "./system.svelte";
  import RunningList from "./RunningList.svelte";
  import Workshop from "./Workshop.svelte";
  import { backgroundPrograms, openPrograms, runningOf, waitingPrograms, type Load, type Running } from "./running-model";

  let {
    sort = $bindable("cpu"),
    onopen,
    onchanged,
    onpage,
  }: {
    /** What the running programs are sorted by. */
    sort?: Load;
    /** Opens a tool of the sidebar. */
    onopen: (id: string) => void;
    onchanged: () => Promise<void>;
    /** Opens a page of Systems. */
    onpage: (hash: string) => void;
  } = $props();

  /** Rows of what runs before "show all". */
  const FEW = 5;

  let active = $state<Running[]>([]);
  let list = $state<Running[]>([]);
  let icons = $state<Record<string, string>>({});
  let all = $state(false);
  let background = $state(false);
  let stopping = $state<Running | null>(null);

  const call = <T,>(method: string, params: Record<string, unknown> = {}) => api.call(SYSTEM_ID, method, params) as Promise<T>;

  const open = $derived(openPrograms(active, sort));
  const services = $derived(backgroundPrograms(active));
  const waiting = $derived(waitingPrograms(active, list));
  const running = $derived(runningOf(allEntries(), active));

  const asked = new Set<string>();
  async function loadIcons(programs: Running[]) {
    for (const { icon } of programs) {
      if (!icon || asked.has(icon)) continue;
      asked.add(icon);
      call<{ url?: string }>("systems.icon", { icon })
        .then((r) => r.url && (icons[icon] = r.url))
        .catch(() => asked.delete(icon));
    }
  }

  async function load() {
    const [a, l] = await Promise.all([
      call<{ programs: Running[] }>("systems.programs.active"),
      call<{ programs: Running[] }>("systems.programs.list"),
    ]);
    active = a.programs;
    list = l.programs;
    loadIcons([...openPrograms(active, sort), ...waiting]);
    if (background) loadIcons(services);
  }

  onMount(() => {
    let timer: ReturnType<typeof setTimeout>;
    let stopped = false;
    // The next request waits for the answer of the last one. Messages about
    // the service itself stand in the frame above.
    const again = async () => {
      if (!document.hidden) await load().catch(() => {});
      if (!stopped) timer = setTimeout(again, 2000);
    };
    again();
    return () => {
      stopped = true;
      clearTimeout(timer);
    };
  });

  const run = (method: string, p: Running) =>
    call(method, { id: p.id })
      .then(() => load())
      .catch((e) => toast(`${p.name}: ${errText(e)}`));

  function stop() {
    if (stopping) run("systems.programs.stop", stopping);
    stopping = null;
  }

  const row = {
    onopen: (p: Running) => onpage(`programs/${p.id}`),
    onfolder: (p: Running) => void run("systems.programs.show", p),
    onstop: (p: Running) => (stopping = p),
    onstart: (p: Running) => void run("systems.programs.start", p),
  };

  /** A launcher, shortcut or program file dropped on the page is watched. */
  async function dropped(paths: string[]) {
    try {
      const files = await api.filesCheck(paths);
      let last: { program: { id: string } } | null = null;
      for (const path of files.slice(0, 20)) last = await call("systems.programs.add_file", { path });
      if (last && files.length === 1) onpage(`programs/${last.program.id}`);
      else await load();
    } catch {
      toast(t("prog.dropFailed"));
    }
  }
</script>

<div class="programs" use:dropTarget={{ accepts: (p) => p.some((x) => !isBackupPath(x)), drop: dropped }}>
  <Workshop place="programs" {onopen} {onchanged} {running} onstop={row.onstop} onfolder={row.onfolder} ondetails={row.onopen}>
    {#snippet tools()}
      <wa-button appearance="outlined" title={t("prog.tidyHint")} onclick={() => onpage("cleanup")}>
        <span slot="start"><Sparkles size={16} aria-hidden="true" /></span>{t("prog.tidy")}
      </wa-button>
    {/snippet}
    {#snippet before()}
      {#if open.length}
        <section>
          <div class="ghead">
            <h2>{t("prog.running")}</h2>
            <span class="n">{open.length}</span>
            <span class="line"></span>
            {#if open.length > FEW}
              <button class="bare fold" aria-expanded={all} onclick={() => (all = !all)}>
                {all ? t("prog.fewer") : t("prog.all")}
                <span class="chev" class:folded={!all}><ChevronDown size={16} aria-hidden="true" /></span>
              </button>
            {/if}
          </div>
          <RunningList programs={all ? open : open.slice(0, FEW)} {icons} {sort} label={t("prog.running")} onsort={(by) => (sort = by)} {...row} />
        </section>
      {/if}
    {/snippet}
    {#snippet after()}
      <section>
        <div class="ghead">
          <h2>{t("prog.watched")}</h2>
          <span class="line"></span>
          <wa-button size="s" appearance="outlined" onclick={() => onpage("programs/+add")}>
            <span slot="start"><Plus size={16} aria-hidden="true" /></span>{t("prog.add")}
          </wa-button>
        </div>
        <p class="hint">{t("prog.watchedHint")}</p>
        {#if waiting.length}<RunningList programs={waiting} {icons} label={t("prog.watched")} {...row} />{/if}
      </section>
      {#if services.length}
        <section>
          <div class="ghead">
            <h2>{t("prog.background")}</h2>
            <span class="n">{services.length}</span>
            <span class="line"></span>
            <button
              class="bare fold"
              aria-expanded={background}
              onclick={() => {
                background = !background;
                if (background) loadIcons(services);
              }}
            >
              {background ? t("ws.hide") : t("ws.show")}
              <span class="chev" class:folded={!background}><ChevronDown size={16} aria-hidden="true" /></span>
            </button>
          </div>
          {#if background}<RunningList programs={services} {icons} label={t("prog.background")} {...row} />{/if}
        </section>
      {/if}
    {/snippet}
  </Workshop>
</div>

<wa-dialog
  label={stopping ? t("prog.close", { name: stopping.name }) : ""}
  open={stopping !== null}
  onwa-after-hide={(e: Event) => {
    if (e.target === e.currentTarget) stopping = null;
  }}
>
  <p>{t("prog.closeText")}</p>
  <div slot="footer" class="buttons">
    <wa-button appearance="outlined" onclick={() => (stopping = null)}>{t("common.cancel")}</wa-button>
    <wa-button variant="danger" onclick={stop}>{t("prog.closeNow")}</wa-button>
  </div>
</wa-dialog>

<style>
  .programs {
    display: flex;
    flex-direction: column;
    flex: 1 0 auto;
  }
  section {
    margin-top: var(--wa-space-xl);
  }
  /* The headings of the groups below (see Workshop). */
  .ghead {
    display: flex;
    align-items: center;
    gap: var(--wa-space-s);
    margin-bottom: var(--wa-space-s);
  }
  h2 {
    margin: 0;
    font-size: var(--wa-font-size-m);
    font-weight: var(--wa-font-weight-semibold);
    white-space: nowrap;
  }
  .n,
  .hint,
  .fold {
    color: var(--wa-color-text-quiet);
    font-size: var(--wa-font-size-s);
  }
  .hint {
    margin: 0 0 var(--wa-space-s);
  }
  .line {
    flex: 1;
    min-width: var(--wa-space-m);
    height: 1px;
    background: var(--wa-color-surface-border);
  }
  .fold {
    display: inline-flex;
    gap: var(--wa-space-3xs);
    align-items: center;
    padding: 3px 6px;
    border-radius: var(--wa-border-radius-s);
  }
  .fold:hover {
    color: var(--wa-color-text-normal);
    background: var(--wa-color-neutral-fill-quiet);
  }
  .fold:focus-visible {
    outline: 2px solid var(--wa-color-focus);
  }
  .chev {
    display: grid;
    transition: transform 0.2s;
  }
  .chev.folded {
    transform: rotate(-90deg);
  }
  .buttons {
    display: flex;
    justify-content: flex-end;
    flex-wrap: wrap;
    gap: var(--wa-space-xs);
  }
  @media (prefers-reduced-motion: reduce) {
    .chev {
      transition: none;
    }
  }
</style>
