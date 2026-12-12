<!--
  Frame of every tuxhub page, laid out like the tools (reference: Systems):
  the tabs sit in a bar that sticks to the top while the page scrolls, the
  content is a centred column of at most 960px. The tabs only switch; the
  page shows the matching content itself (`active`).
  `wide` lets the content use the full width, for an embedded app window.
-->
<script lang="ts" module>
  import type { Clock } from "@lucide/svelte";

  export type ShellTab = { id: string; label: string; icon?: typeof Clock | null };
</script>

<script lang="ts">
  import type { Snippet } from "svelte";

  let {
    tabs,
    active,
    label,
    onselect,
    bar,
    children,
    wide = false,
  }: {
    tabs: ShellTab[];
    active: string;
    /** Name of the tab list for screen readers. */
    label: string;
    onselect?: (id: string) => void;
    /** Buttons at the end of the tab bar. */
    bar?: Snippet;
    children: Snippet;
    wide?: boolean;
  } = $props();

  function ontabshow(e: Event) {
    if (e.target !== e.currentTarget) return;
    onselect?.((e as CustomEvent<{ name: string }>).detail.name);
  }
</script>

<div class="shell" class:wide>
  <header class="topbar">
    <wa-tab-group class="tabs" activation="manual" {active} aria-label={label} onwa-tab-show={ontabshow}>
      {#each tabs as tab (tab.id)}
        <wa-tab slot="nav" panel={tab.id}>
          <span class="tab">
            {#if tab.icon}<tab.icon size={16} aria-hidden="true" />{/if}
            {tab.label}
          </span>
        </wa-tab>
      {/each}
    </wa-tab-group>
    {#if bar}<div class="bar">{@render bar()}</div>{/if}
  </header>
  <div class="column">
    {@render children()}
  </div>
</div>

<style>
  /* The tool frames start at the page margin less the room they keep for
     card shadows; the hub's own pages line up with them. */
  .shell {
    --edge: calc(var(--tuxhub-page-margin) - var(--wa-space-2xs));
    --column: calc(960px + 2 * var(--edge));
    display: flex;
    flex-direction: column;
    flex: 1 0 auto;
  }
  .shell.wide {
    flex: 1 1 0;
    min-height: 0;
  }
  .topbar {
    position: sticky;
    top: 0;
    z-index: 5;
    width: 100%;
    max-width: var(--column);
    margin-inline: auto;
    padding: var(--edge) var(--edge) 0;
    /* Narrow windows scroll the tabs, not the page. */
    overflow-x: clip;
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0 var(--wa-space-m);
    background: var(--wa-color-surface-lowered);
  }
  .wide .topbar,
  .wide .column {
    max-width: none;
  }
  .tabs {
    flex: 1;
    min-width: 0;
  }
  .tabs wa-tab::part(base) {
    padding-inline: var(--wa-space-m);
  }
  .tabs::part(body) {
    display: none;
  }
  .tab {
    display: inline-flex;
    align-items: center;
    gap: var(--wa-space-2xs);
    white-space: nowrap;
  }
  .bar {
    display: flex;
    align-items: center;
    gap: var(--wa-space-2xs);
    flex-wrap: wrap;
    margin-inline-start: auto;
  }
  .column {
    display: flex;
    flex-direction: column;
    gap: var(--tuxhub-card-gap);
    width: 100%;
    max-width: var(--column);
    margin-inline: auto;
    /* Same as a tool inside tuxhub: the frame margin plus the room for card
       shadows. */
    padding: var(--wa-space-l) var(--tuxhub-page-margin) var(--tuxhub-page-margin);
  }
  .wide .column {
    flex: 1;
    min-height: 0;
  }
  @media (max-width: 860px) {
    .shell {
      --edge: calc(var(--wa-space-m) - var(--wa-space-2xs));
    }
    .column {
      padding: var(--wa-space-l) var(--wa-space-m) var(--wa-space-m);
    }
  }
</style>
