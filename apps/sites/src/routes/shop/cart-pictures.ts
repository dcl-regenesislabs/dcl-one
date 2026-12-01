import { CART_PICTURES } from "@shop/cart/pictureConfig";
import { cartPicturesScript } from "@web-core/cartPictures";

import { headAccountScript } from "@/data/lib/auth/head-account";

/** The cart document's head script: the stored cart's first pictures start to load while the head parses. */
export function cartPicturesHeadScript(): string {
  return cartPicturesScript(CART_PICTURES, headAccountScript());
}
