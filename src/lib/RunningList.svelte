<script lang="ts">
  // Programs of Systems as a table: what runs with its load, or what is
  // watched and does not run. A row leads to the page of the program.
  import { AppWindow, FolderOpen, Play, X } from "@lucide/svelte";
  import { i18n, t } from "./i18n.svelte";
  import { keepPlaces, LOADS, loadText, type Load, type Running } from "./running-model";

  let {
    programs,
    icons,
    label,
    sort = null,
    onsort,
    onopen,
    onfolder,
    onstop,
    onstart,
  }: {
    programs: Running[];
    /** Icon addresses by the icon Systems names. */
    icons: Record<string, string>;
    label: string;
    sort?: Load | null;
    /** The column names sort the list. */
    onsort?: (by: Load) => void;
    onopen: (p: Running) => void;
    onfolder: (p: Running) => void;
    onstop: (p: Running) => void;
    onstart: (p: Running) => void;
  } = $props();

  let busy = $state(false);
  let shown: string[] = [];
  // Nothing changes its place under the pointer.
  const rows = $derived.by(() => {
    const next = busy ? keepPlaces(programs, shown) : programs;
    shown = next.map((p) => p.id);
    return next;
  });
</script>

{#if onsort}
  <div class="columns" role="group" aria-label={t("ws.sort")}>
    <span class="small">{t("prog.program")}</span>
    {#each LOADS as l (l)}
      <button class="bare cell {l}" aria-pressed={sort === l} onclick={() => onsort(l)}>{t(`prog.load.${l}`)}</button>
    {/each}
    <span class="acts"></span>
  </div>
{/if}
<ul
  aria-label={label}
  onpointerenter={() => (busy = true)}
  onpointerleave={() => (busy = false)}
  onfocusin={() => (busy = true)}
  onfocusout={() => (busy = false)}
>
  {#each rows as p (p.id)}
    <li>
      <button class="bare open" onclick={() => onopen(p)}>
        {#if p.icon && icons[p.icon]}<img src={icons[p.icon]} alt="" width="28" height="28" />{:else}<span class="noicon"><AppWindow size={24} strokeWidth={1.5} aria-hidden="true" /></span>{/if}
        <span class="name">{p.name}</span>
        {#if p.state === "running"}
          {#each LOADS as l (l)}<span class="cell {l}" class:sorted={sort === l}>{loadText(p, l, i18n.locale)}</span>{/each}
        {:else}
          <span class="state">{t(p.state === "stopped" ? "prog.stopped" : "prog.notFound")}</span>
        {/if}
      </button>
      <span class="acts">
        <wa-button size="s" appearance="plain" title={t("prog.folder", { name: p.name })} onclick={() => onfolder(p)}>
          <FolderOpen size={16} aria-hidden="true" /><span class="wa-visually-hidden">{t("prog.folder", { name: p.name })}</span>
        </wa-button>
        {#if p.state === "running" && p.mine && (p.app || !p.live)}
          <wa-button size="s" appearance="plain" title={t("prog.close", { name: p.name })} onclick={() => onstop(p)}>
            <X size={16} aria-hidden="true" /><span class="wa-visually-hidden">{t("prog.close", { name: p.name })}</span>
          </wa-button>
        {:else if p.state === "stopped" && p.command?.length}
          <wa-button size="s" appearance="plain" title={t("prog.start", { name: p.name })} onclick={() => onstart(p)}>
            <Play size={16} aria-hidden="true" /><span class="wa-visually-hidden">{t("prog.start", { name: p.name })}</span>
          </wa-button>
        {/if}
      </span>
    </li>
  {/each}
</ul>

<style>
  ul {
    list-style: none;
    margin: 0;
    padding: 0;
    background: var(--wa-color-surface-default);
    border: var(--wa-border-width-s) solid var(--wa-color-surface-border);
    border-radius: var(--wa-border-radius-l);
    overflow: hidden;
  }
  li,
  .columns {
    display: flex;
    align-items: center;
  }
  li + li {
    border-top: var(--wa-border-width-s) solid var(--wa-color-surface-border);
  }
  li:hover {
    background: var(--wa-color-neutral-fill-quiet);
  }
  .open {
    display: flex;
    flex: 1;
    align-items: center;
    gap: var(--wa-space-s);
    min-width: 0;
    min-height: 48px;
    padding: var(--wa-space-2xs) 0 var(--wa-space-2xs) var(--wa-space-m);
    text-align: start;
  }
  .open:focus-visible,
  .columns button:focus-visible {
    outline: 2px solid var(--wa-color-focus);
    outline-offset: -2px;
  }
  img,
  .noicon {
    flex: none;
    width: 28px;
    height: 28px;
    object-fit: contain;
  }
  .noicon {
    display: grid;
    place-items: center;
    color: var(--wa-color-text-quiet);
  }
  .name,
  .columns > span:first-child {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .name {
    font-weight: var(--wa-font-weight-semibold);
  }
  .columns {
    gap: var(--wa-space-s);
    padding-inline-start: var(--wa-space-m);
    color: var(--wa-color-text-quiet);
  }
  .small,
  .columns button,
  .state {
    font-size: var(--wa-font-size-s);
  }
  .columns button {
    min-height: 32px;
  }
  .columns button:hover {
    color: var(--wa-color-text-normal);
  }
  .cell {
    flex: none;
    width: 4.75rem;
    color: var(--wa-color-text-quiet);
    font-variant-numeric: tabular-nums;
    text-align: end;
    white-space: nowrap;
  }
  .cell.net {
    width: 6rem;
  }
  .cell.sorted,
  .columns button[aria-pressed="true"] {
    color: var(--wa-color-text-normal);
    font-weight: var(--wa-font-weight-semibold);
  }
  .state {
    color: var(--wa-color-text-quiet);
  }
  .acts {
    display: flex;
    flex: none;
    justify-content: flex-end;
    width: 6rem;
  }
  @media (max-width: 860px) {
    .gpu,
    .net {
      display: none;
    }
  }
</style>
