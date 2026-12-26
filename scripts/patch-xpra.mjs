// Fixes the xpra client in the finished build. The files in static/xpra stay
// as xpra publishes them (see static/xpra/SOURCE.txt).
//
// The client writes the title of a window as HTML, but titles are text and
// often come from outside (a web page, a chat).
import { readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const EDITS = [
  ['id="title${wid}">${this.title}</span>', 'id="title${wid}"></span>'],
  ["jQuery(this.div).prepend(head);", "jQuery(this.div).prepend(head);\n    jQuery(`#title${wid}`).text(this.title);"],
  ["jQuery(`#title${this.wid}`).html(this.title);", "jQuery(`#title${this.wid}`).text(this.title);"],
];

/** Window.js with titles as text; fails when xpra changed these places. */
export function patchWindow(source) {
  for (const [from, to] of EDITS) {
    if (source.split(from).length !== 2) throw new Error(`Window.js of xpra changed: ${from}`);
    source = source.replace(from, () => to);
  }
  return source;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const file = new URL("../build/xpra/js/Window.js", import.meta.url);
  writeFileSync(file, patchWindow(readFileSync(file, "utf8")));
}
