<script lang="ts">
  // The System page: the interface of Systems, which ships with tuxhub. It
  // has no menu: Systems is part of tuxhub and is never removed on its own.
  import { t } from "./i18n.svelte";
  import { system, SYSTEM_ID } from "./system.svelte";
  import { LOADS, type Load } from "./running-model";
  import Programs from "./Programs.svelte";
  import ToolFrame from "./ToolFrame.svelte";

  let {
    query = "",
    onopen = () => {},
    onchanged = () => {},
  }: {
    /** `?part=settings` shows only the settings of Systems. */
    query?: string;
    /** Opens a tool of the sidebar. */
    onopen?: (id: string) => void;
    onchanged?: () => void | Promise<void>;
  } = $props();

  const status = $derived(system.status);

  let frame = $state<ToolFrame>();
  /** The height of the tabs while tuxhub shows the programs below them;
   * null while Systems fills the page. */
  let head = $state<number | null>(null);
  let sort = $state<Load>("cpu");

  /** A page asked for before the frame was ready. */
  let wanted: string | null = null;

  /** Opens a page of Systems, such as `programs`. */
  export function openPage(hash: string) {
    if (ready) frame?.openPage(hash);
    else wanted = hash;
  }

  let ready = false;

  function shown(page: { page: string; height: number | null; sort: string | null }) {
    head = page.page === "programs" ? page.height : null;
    sort = LOADS.find((l) => l === page.sort) ?? sort;
    ready = true;
    if (wanted) frame?.openPage(wanted);
    wanted = null;
  }
</script>

<div class="system" class:embedded={!!query} class:head={head !== null}>
  {#if status?.error}
    <wa-callout variant="warning">
      {t("system.error", { error: status.error })}
    </wa-callout>
  {/if}
  {#if status?.ui}
    <ToolFrame id={SYSTEM_ID} title={t("nav.system")} ui={status.ui} {query} live height={head} onpage={query ? undefined : shown} {onchanged} bind:this={frame} />
  {:else if !status?.error}
    <!-- Setting up Systems takes a moment at the first start after an update. -->
    <p class="starting muted" role="status"><wa-spinner></wa-spinner> {t("system.starting")}</p>
  {/if}
</div>
{#if head !== null}
  <Programs bind:sort {onopen} onchanged={async () => onchanged()} onpage={openPage} />
{/if}

<style>
  .system {
    flex: 1;
    display: flex;
    flex-direction: column;
    gap: var(--tuxhub-card-gap);
    min-height: 0;
    padding: var(--tuxhub-page-margin);
  }
  /* Only the tabs; the programs follow below. */
  .system.head {
    flex: none;
    padding-bottom: 0;
  }
  /* Inside the settings the page around it keeps the margins. */
  .system.embedded {
    padding: 0;
    min-height: 480px;
  }
  /* The error names a path, which is long and has no spaces. */
  wa-callout {
    overflow-wrap: anywhere;
  }
  .starting {
    display: flex;
    align-items: center;
    gap: var(--wa-space-xs);
  }
  @media (max-width: 860px) {
    .system:not(.embedded) {
      padding: var(--wa-space-m);
    }
  }
</style>
