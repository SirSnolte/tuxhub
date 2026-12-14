<script lang="ts">
  // The System page: the interface of Systems, which ships with tuxhub. It
  // has no menu: Systems is part of tuxhub and is never removed on its own.
  import { t } from "./i18n.svelte";
  import { system, SYSTEM_ID } from "./system.svelte";
  import ToolFrame from "./ToolFrame.svelte";

  let {
    query = "",
    onchanged = () => {},
  }: {
    /** `?part=settings` shows only the settings of Systems. */
    query?: string;
    onchanged?: () => void;
  } = $props();

  const status = $derived(system.status);
</script>

<div class="system" class:embedded={!!query}>
  {#if status?.error}
    <wa-callout variant="warning">
      {t("system.error", { error: status.error })}
    </wa-callout>
  {/if}
  {#if status?.ui}
    <ToolFrame id={SYSTEM_ID} title={t("nav.system")} ui={status.ui} {query} live {onchanged} />
  {:else if !status?.error}
    <!-- Setting up Systems takes a moment at the first start after an update. -->
    <p class="starting muted" role="status"><wa-spinner></wa-spinner> {t("system.starting")}</p>
  {/if}
</div>

<style>
  .system {
    flex: 1;
    display: flex;
    flex-direction: column;
    gap: var(--tuxhub-card-gap);
    min-height: 0;
    padding: var(--tuxhub-page-margin);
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
