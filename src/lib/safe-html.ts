// HTML from Markdown that others wrote (READMEs, release notes), shown in
// tuxhub's own page.
import { marked } from "marked";
import DOMPurify from "dompurify";

/** Text and pictures only: no scripts, nothing that styles or covers the page
 * around it, and no links besides `<a>` (image maps, forms). */
export const TEXT_ONLY = {
  USE_PROFILES: { html: true },
  FORBID_TAGS: ["style", "map", "area", "form", "input", "button", "textarea", "select", "dialog", "audio", "video"],
  FORBID_ATTR: ["style", "class", "id", "name", "usemap", "popover", "popovertarget", "background"],
};

export function safeHtml(markdown: string): string {
  return DOMPurify.sanitize(marked.parse(markdown, { async: false }), TEXT_ONLY);
}

/** The target of the link that was clicked in such a text, or null. Also for
 * the middle mouse button (`auxclick`). The click itself never leads
 * anywhere: links open in the browser, not in tuxhub's window. */
export function clickedLink(e: MouseEvent): string | null {
  const link = (e.target as Element).closest("[href]");
  if (!link) return null;
  e.preventDefault();
  return link.getAttribute("href");
}
