// The parts of the interface. tuxhub shows the settings in its own settings
// (`index.html?part=settings`) and everything else on its System page
// (`index.html`). Any other value of `part` means the System page.

"use strict";

const SystemsPart = (() => {
  const ALL = ["overview", "programs", "cleanup", "hardware", "fans", "automations", "settings", "logs"];

  function partOf(search) {
    return new URLSearchParams(search).get("part") === "settings" ? "settings" : "main";
  }

  function pagesOf(part) {
    return part === "settings" ? ["settings"] : ALL.filter((page) => page !== "settings");
  }

  // The page and the part after it: `#hardware/cpu` is ["hardware", "cpu"].
  // A page of the other part opens the first page of this one.
  function routeOf(hash, part) {
    const [page, ...rest] = String(hash).replace(/^#/, "").split("/");
    const pages = pagesOf(part);
    return pages.includes(page) ? [page, rest.join("/") || null] : [pages[0], null];
  }

  // Search entries that lead to a page of this part.
  function searchable(entries, part) {
    const pages = pagesOf(part);
    return entries.filter((e) => pages.includes(String(e.href).replace(/^#/, "").split("/")[0]));
  }

  return { partOf, pagesOf, routeOf, searchable };
})();
