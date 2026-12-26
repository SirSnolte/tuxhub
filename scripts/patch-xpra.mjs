// Fixes the xpra client in the finished build. The files in static/xpra stay
// as xpra publishes them (see static/xpra/SOURCE.txt).
//
// The client writes the title of a window as HTML, but titles are text and
// often come from outside (a web page, a chat). The same goes for an address
// an app wants to open.
import { readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const EDITS = [
  ['id="title${wid}">${this.title}</span>', 'id="title${wid}"></span>'],
  ["jQuery(this.div).prepend(head);", "jQuery(this.div).prepend(head);\n    jQuery(`#title${wid}`).text(this.title);"],
  ["jQuery(`#title${this.wid}`).html(this.title);", "jQuery(`#title${this.wid}`).text(this.title);"],
];

// As an address object writes it, a web address holds no quotes or brackets.
const CLIENT_EDITS = [
  [
    "    const url = packet[1];\n    if (!this.open_url) {",
    `    let url = "";
    try {
      const parsed = new URL(packet[1]);
      if (["http:", "https:"].includes(parsed.protocol)) url = parsed.href;
    } catch {}
    if (!url) return;
    if (!this.open_url) {`,
  ],
];

/** Window.js with titles as text; fails when xpra changed these places. */
export const patchWindow = (source) => patch(source, EDITS);
/** Client.js that opens web addresses only. */
export const patchClient = (source) => patch(source, CLIENT_EDITS);

function patch(source, edits) {
  for (const [from, to] of edits) {
    if (source.split(from).length !== 2) throw new Error(`xpra's client changed: ${from}`);
    source = source.replace(from, () => to);
  }
  return source;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  for (const [name, fix] of [["Window", patchWindow], ["Client", patchClient]]) {
    const file = new URL(`../build/xpra/js/${name}.js`, import.meta.url);
    writeFileSync(file, fix(readFileSync(file, "utf8")));
  }
}
