/**
 * An element's text without its aria-hidden subtrees, spaces collapsed: what the markup gives assistive technology as
 * text. A text check, not an accessibility tree: no roles, names or CSS content, and a title (an attribute) is never part
 * of it.
 */
export function textWithoutHidden(element: Element): string {
  const walk = (node: Node): string =>
    node.nodeType === Node.TEXT_NODE ? (node.textContent ?? "") : node instanceof Element && node.getAttribute("aria-hidden") === "true" ? "" : [...node.childNodes].map(walk).join("");
  return walk(element).replace(/\s+/g, " ").trim();
}
