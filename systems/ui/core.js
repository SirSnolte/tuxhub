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
