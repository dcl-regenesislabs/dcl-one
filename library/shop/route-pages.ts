import { SHOP_BASE } from "./route-aliases";

function route<Id extends string>(id: Id, path: string, title: string) {
  return { id, path, title };
}

/** Canonical paths and document titles used by every Shop host. */
export const SHOP_ROUTES = [
  route("overview", "overview", "Overview"),
  route("items", "items", "Browse Collectibles"),
  route("event", "event", "Browse Collectibles"),
  route("itemDetail", "item/:contractAddress/:itemId", "Item"),
  route("tokenDetail", "token/:contractAddress/:tokenId", "Item"),
  route("collection", "collection/:contractAddress", "Collection"),
  route("creator", "items/creator/:address", "Creator"),
  route("outfitStudioManage", "outfits/manage", "Outfit Studio"),
  route("outfitStudioNew", "outfits/new", "Outfit Studio"),
  route("outfitStudioEdit", "outfits/:id/edit", "Outfit Studio"),
  route("outfitDetail", "items/outfits/:id", "Outfit"),
  route("storeSettings", "store-settings", "Store Settings"),
  route("myItems", "my-items", "My Items"),
  route("myStore", "my-store", "My Store"),
  route("myFavorites", "my-favorites", "My Favorites"),
  route("favoriteList", "my-favorites/:listId", "Favorites list"),
  route("activity", "activity", "Activity"),
  route("cart", "cart", "Cart"),
  route("credits", "credits", "Buy Credits"),
  route("success", "success", "Purchase Complete"),
  route("lands", "lands", "Land"),
  route("names", "names", "Browse Collectibles"),
  route("account", "accounts/:address", "Account"),
  route("settings", "settings", "Settings"),
  route("rankings", "rankings", "Rankings"),
  route("tokenSell", "token/:contractAddress/:tokenId/sell", "Sell"),
  route("tokenCancel", "token/:contractAddress/:tokenId/cancel", "Cancel listing"),
  route("tokenTransfer", "token/:contractAddress/:tokenId/transfer", "Transfer"),
  route("tokenBid", "token/:contractAddress/:tokenId/bid", "Place a bid"),
  route("tokenBids", "token/:contractAddress/:tokenId/bids", "Bids"),
  route("tokenManage", "token/:contractAddress/:tokenId/manage", "Manage"),
  route("tokenRent", "token/:contractAddress/:tokenId/rent", "Rent"),
  route("tokenBuyStatus", "token/:contractAddress/:tokenId/buy/status", "Purchase status"),
  route("itemBid", "item/:contractAddress/:itemId/bid", "Place a bid"),
  route("itemBuyStatus", "item/:contractAddress/:itemId/buy/status", "Purchase status"),
  route("notFound", "*", "Page Not Found"),
] as const;

export type ShopPageId = (typeof SHOP_ROUTES)[number]["id"];

export function shopPath(id: Exclude<ShopPageId, "notFound">, params: Record<string, string | number> = {}): string {
  const found = SHOP_ROUTES.find((p) => p.id === id)!;
  const path = found.path.replace(/:([A-Za-z]+)/g, (_, name: string) => {
    const value = params[name];
    if (value === undefined) throw new TypeError(`missing :${name} for ${id}`);
    return encodeURIComponent(String(value));
  });
  return `${SHOP_BASE}/${path}`;
}
