<script lang="ts">
  // First start of a fresh tuxhub: restore from a backup, or start with an empty hub.
  import { ArchiveRestore } from "@lucide/svelte";
  import { t } from "./i18n.svelte";

  let { onrestore, onfresh }: { onrestore: () => void; onfresh: () => void } = $props();
</script>

<section class="welcome" aria-labelledby="welcome-title">
  <img src="/logo.svg" alt="" width="72" height="72" />
  <h1 id="welcome-title">{t("welcome.title")}</h1>
  <p class="muted">{t("welcome.text")}</p>
  <div class="buttons">
    <wa-button variant="brand" size="large" onclick={onrestore}>
      <ArchiveRestore slot="start" size={18} aria-hidden="true" />
      {t("welcome.restore")}
    </wa-button>
    <wa-button appearance="outlined" size="large" onclick={onfresh}>{t("welcome.fresh")}</wa-button>
  </div>
  <p class="muted small">{t("restore.intro")}</p>
</section>

<style>
  .welcome {
    display: grid;
    justify-items: center;
    gap: var(--wa-space-m);
    max-width: 34rem;
    margin: auto;
    padding: var(--wa-space-2xl) var(--tuxhub-page-margin);
    text-align: center;
  }
  h1 {
    margin: 0;
  }
  p {
    margin: 0;
  }
  .buttons {
    display: flex;
    flex-wrap: wrap;
    justify-content: center;
    gap: var(--wa-space-s);
  }
</style>
