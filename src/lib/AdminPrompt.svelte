<script lang="ts">
  // Says right before a password prompt of the system what it is for.
  // In a view it shows the prompts of `purposes` and claims them; `fallback`
  // (the hub's own, floating) shows the prompts no view claims. `inline`
  // shows it as the current line of a progress text.
  import { onMount } from "svelte";
  import { Lock } from "@lucide/svelte";
  import type { AdminPurpose } from "./admin-prompt";
  import { adminPrompts, claim, hintText } from "./admin-prompts.svelte";

  let {
    purposes = [],
    fallback = false,
    inline = false,
  }: { purposes?: AdminPurpose[]; fallback?: boolean; inline?: boolean } = $props();

  onMount(() => (fallback ? undefined : claim(purposes)));

  const prompt = $derived.by(() => {
    const p = adminPrompts.current;
    if (!p) return null;
    if (fallback) return adminPrompts.claims[p.purpose] ? null : p;
    return purposes.includes(p.purpose) ? p : null;
  });
</script>

{#if prompt}
  {#if inline}
    <span class="line" role="status"><Lock size={14} aria-hidden="true" />{hintText(prompt)}</span>
  {:else}
    <!-- The floating note sits in the live region of the toasts. -->
    <wa-callout class:floating={fallback} variant="brand" size="small" role={fallback ? undefined : "status"}>
      <span slot="icon"><Lock size={16} aria-hidden="true" /></span>
      {hintText(prompt)}
    </wa-callout>
  {/if}
{/if}

<style>
  .line {
    display: inline-flex;
    align-items: center;
    gap: var(--wa-space-2xs);
  }
  .floating {
    box-shadow: var(--wa-shadow-l);
  }
</style>
