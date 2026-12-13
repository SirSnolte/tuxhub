// Helpers every part of the interface uses: language, texts, elements.

"use strict";

let locale = navigator.language?.toLowerCase().startsWith("de") ? "de" : "en";
let status = { state: "offline" };
let settings = null;

const $ = (id) => document.getElementById(id);

function t(key, vars = {}) {
  let s = STRINGS[locale][key] ?? STRINGS.en[key] ?? key;
  for (const [k, v] of Object.entries(vars)) s = s.replaceAll(`{${k}}`, String(v));
  return s;
}

function el(tag, props = {}, ...children) {
  const node = document.createElement(tag);
  const { dataset, ...rest } = props;
  Object.assign(node, rest);
  Object.assign(node.dataset, dataset ?? {});
  node.append(...children.filter((c) => c !== "" && c != null));
  return node;
}

// ------------------------------------------------------------- Passwords

// The password dialog of the system that is about to open or is open, as
// the service names it (elevate.rs): {for, os, first, ...}; otherwise null.
let asking = null;

// A list in words: "a, b and c".
function listWords(items) {
  return items.length < 2 ? items.join("") : `${items.slice(0, -1).join(", ")} ${t("prompt.and")} ${items.at(-1)}`;
}

// What the dialog is for, in one sentence.
function promptText(p) {
  let what;
  if (p.for === "setup") what = p.driver ? t("prompt.do.setup.driver", { driver: p.driver }) : t("prompt.do.setup");
  else if (p.for === "overdrive") what = t(p.on ? "prompt.do.overdrive.on" : "prompt.do.overdrive.off");
  else if (p.for === "cleanup") what = t("prompt.do.cleanup", { list: listWords((p.actions ?? []).map((a) => t(`prompt.part.${a}`))) });
  else if (p.for === "optimize") what = (p.steps ?? []).length === 1 ? t("prompt.do.optimize.one") : t("prompt.do.optimize", { n: (p.steps ?? []).length });
  else what = t(`prompt.do.${p.for}`);
  const text = t(p.os === "windows" ? "prompt.windows" : "prompt.linux", { what });
  return p.first ? `${text} ${t("prompt.first")}` : text;
}

function promptCallout(p) {
  return el(
    "wa-callout",
    { variant: "brand", className: "prompt" },
    el("wa-icon", { slot: "icon", src: "icons/lock.svg", ariaHidden: "true" }),
    el("span", { textContent: promptText(p) }),
  );
}

// An error worth showing: a closed password dialog is none.
const realError = (e) => (e && e !== "cancelled" ? e : null);
