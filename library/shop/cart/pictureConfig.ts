import { PAYMENT_METHODS } from "../model/settlement";
import { ANONYMOUS, CART_KEY_PREFIX } from "../checkout/persistenceKeys";

/** The cart lines whose pictures load at once on the first screen. */
export const PRIORITY_LINE_COUNT = 3;

export const CART_PICTURES = {
  carts: CART_KEY_PREFIX,
  anonymous: ANONYMOUS,
  methods: PAYMENT_METHODS,
  count: PRIORITY_LINE_COUNT,
};
