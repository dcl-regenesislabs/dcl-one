/** A stylesheet a document states: an inline `<style>`'s text, or a stylesheet `<link>`'s href (null without one). */
export type Stylesheet = { inline: string; href?: undefined } | { inline?: undefined; href: string | null };

const SHEET = /<style\b[^>]*>([^<]*)<\/style>|<link\b[^>]*>/g;
// An attribute counts only after whitespace, so `data-rel="stylesheet"` is not `rel`.
const REL = /\srel="stylesheet"/;
const HREF = /\shref="([^"]*)"/;

/**
 * The stylesheets in a document's HTML, in document order. A `<link>` is read as a whole tag, so its attributes may come in
 * any order; values are double-quoted, as React and Vite write them.
 */
export function stylesheetsOf(html: string): Stylesheet[] {
  return [...html.matchAll(SHEET)].flatMap(([tag, inline]): Stylesheet[] => {
    if (inline !== undefined) return [{ inline }];
    if (!REL.test(tag)) return [];
    return [{ href: HREF.exec(tag)?.[1] ?? null }];
  });
}
