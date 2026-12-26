<script lang="ts">
  // The tree of a backup: items (hub, tools, apps) with their groups. An item's checkbox is
  // checked, partly checked or empty; groups that cannot be chosen are off with their reason.
  // Used to choose what goes into a backup and what comes back from one.
  import { i18n, t, tCode } from "./i18n.svelte";
  import { checkedOf } from "./wa";
  import { formatBytes, installTarget, itemState, toggleGroup, toggleItem, type Choice, type TreeItem } from "./backup-model";

  let {
    items,
    choice = $bindable(),
    sizes = true,
    found = {},
    onfind,
  }: {
    items: TreeItem[];
    choice: Choice;
    sizes?: boolean;
    /** Item key -> store id chosen with "Find…". */
    found?: Record<string, string>;
    onfind?: (item: TreeItem) => void;
  } = $props();

  const variants: Record<string, string> = {
    "will-be-installed": "brand",
    "already-installed": "success",
    "tool-update-first": "warning",
    find: "warning",
    "install-manually": "neutral",
    "settings-not-known": "neutral",
    "backup-error": "danger",
    damaged: "danger",
    "failed-at-backup": "danger",
    "not-portable": "neutral",
  };

  function badgeText(b: string): string {
    return tCode(`backup.badge.${b}`, b);
  }

  function variant(b: string): string {
    if (b.startsWith("not-available")) return "neutral";
    if (b.startsWith("script-for") || b === "can-start-programs") return "warning";
    return variants[b] ?? "neutral";
  }

  function itemBytes(item: TreeItem): number {
    return item.groups.reduce((n, g) => n + (choice[item.key]?.includes(g.id) ? g.bytes : 0), 0);
  }

  const order: Record<string, number> = { hub: 0, tool: 1, app: 2 };
  const sorted = $derived([...items].sort((a, b) => order[a.kind] - order[b.kind] || a.name.localeCompare(b.name, i18n.locale)));
</script>

<ul class="tree" role="tree" aria-multiselectable="true">
  {#each sorted as item (item.key)}
    {@const state = itemState(choice, item)}
    <li role="treeitem" aria-selected={state !== "none"} aria-expanded={item.groups.length > 0 ? true : undefined}>
      <div class="row item" class:off={!!item.disabled}>
        <wa-checkbox
          checked={state === "all"}
          indeterminate={state === "some"}
          disabled={!!item.disabled}
          onchange={(e: Event) => (choice = toggleItem(choice, item, checkedOf(e)))}
        >
          <span class="name">{item.kind === "hub" ? "tuxhub" : item.name}</span>
          {#if item.version}<span class="muted small">{item.version}</span>{/if}
          {#if installTarget(item.plan)}<span class="muted small target">{installTarget(item.plan)}</span>{/if}
        </wa-checkbox>
        <span class="badges">
          {#if item.disabled}
            <wa-tag size="small" variant="neutral">{badgeText(item.disabled)}</wa-tag>
          {/if}
          {#if found[item.key]}
            <wa-tag size="small" variant="brand">{t("restore.found", { id: found[item.key] })}</wa-tag>
          {:else}
            {#each item.badges as b (b)}
              <wa-tag size="small" variant={variant(b)}>{badgeText(b)}</wa-tag>
            {/each}
          {/if}
          {#if onfind && item.badges.includes("find") && !item.disabled}
            <wa-button size="small" appearance="outlined" onclick={() => onfind?.(item)}>{t("restore.find")}</wa-button>
          {/if}
          {#if sizes && state !== "none" && itemBytes(item) > 0}
            <span class="size muted small">{formatBytes(itemBytes(item), i18n.locale)}</span>
          {/if}
        </span>
      </div>
      {#if item.groups.length}
        <ul role="group">
          {#each item.groups as g (g.id)}
            {@const on = choice[item.key]?.includes(g.id) ?? false}
            <li role="treeitem" aria-selected={on}>
              <div class="row group" class:off={!!g.disabled}>
                <wa-checkbox
                  size="small"
                  checked={on}
                  disabled={!!g.disabled || !!item.disabled}
                  hint={g.description || undefined}
                  onchange={(e: Event) => (choice = toggleGroup(choice, item, g.id, checkedOf(e)))}
                >
                  {g.label}
                </wa-checkbox>
                <span class="badges">
                  {#if g.disabled && g.disabled !== item.disabled}
                    <wa-tag size="small" variant={variant(g.disabled)}>{badgeText(g.disabled)}</wa-tag>
                  {/if}
                  {#each g.badges ?? [] as b (b)}
                    <wa-tag size="small" variant={variant(b)}>{badgeText(b)}</wa-tag>
                  {/each}
                  {#if sizes && g.bytes > 0}
                    <span class="size muted small">{formatBytes(g.bytes, i18n.locale)}</span>
                  {/if}
                </span>
              </div>
            </li>
          {/each}
        </ul>
      {/if}
    </li>
  {/each}
</ul>

<style>
  .tree,
  .tree ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .tree > li + li {
    border-top: var(--wa-border-width-s) solid var(--wa-color-surface-border);
  }
  .tree ul {
    padding-inline-start: var(--wa-space-xl);
    padding-bottom: var(--wa-space-xs);
  }
  .row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--wa-space-2xs) var(--wa-space-s);
    min-height: 2.75rem;
  }
  .row.group {
    min-height: 2.25rem;
  }
  .off {
    opacity: 0.75;
  }
  .name {
    font-weight: var(--wa-font-weight-semibold);
    margin-inline-end: var(--wa-space-2xs);
  }
  .target {
    display: block;
    overflow-wrap: anywhere;
  }
  .badges {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: flex-end;
    gap: var(--wa-space-2xs);
  }
  .size {
    min-width: 4.5em;
    text-align: end;
    font-variant-numeric: tabular-nums;
  }
</style>
