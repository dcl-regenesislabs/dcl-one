const SITE_NAME = "Decentraland Shop";
export const SHOP_DEFAULT_TITLE = `${SITE_NAME} | Wearables & Emotes for Your Avatar`;

export function shopDocumentTitle(title?: string | null): string {
  return title ? `${title} | ${SITE_NAME}` : SHOP_DEFAULT_TITLE;
}

function setMeta(attr: "name" | "property", key: string, value: string): () => void {
  let el = document.head.querySelector<HTMLMetaElement>(`meta[${attr}="${key}"]`);
  const created = !el;
  const previous = el?.getAttribute("content") ?? null;
  if (!el) {
    el = document.createElement("meta");
    el.setAttribute(attr, key);
    document.head.appendChild(el);
  }
  el.setAttribute("content", value);
  return () => {
    if (created) el!.remove();
    else if (previous !== null) el!.setAttribute("content", previous);
    else el!.removeAttribute("content");
  };
}

export interface ShopSeoOptions {
  title?: string | null;
  description?: string | null;
  noindex?: boolean;
  image?: string | null;
}

export function applyShopDocumentMeta({ title, description, noindex, image }: ShopSeoOptions): (() => void) | undefined {
  if (typeof document === "undefined" || !title) return;
  const previous = document.title;
  const full = shopDocumentTitle(title);
  document.title = full;
  const undo = [setMeta("property", "og:title", full)];
  if (description) undo.push(setMeta("name", "description", description), setMeta("property", "og:description", description));
  if (noindex) undo.push(setMeta("name", "robots", "noindex,nofollow"));
  if (image) undo.push(setMeta("property", "og:image", image));
  return () => {
    document.title = previous;
    for (const restore of undo.reverse()) restore();
  };
}
