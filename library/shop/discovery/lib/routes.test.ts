import { describe, expect, it } from "vitest";

import { myItemsRouteFor } from "./routes";

describe("myItemsRouteFor", () => {
  it("opens the shelf that holds what was bought: a parcel or an Estate on the LAND shelf", () => {
    expect(myItemsRouteFor(["parcel"])).toBe("/shop/my-items?section=land");
    expect(myItemsRouteFor(["estate"])).toBe("/shop/my-items?section=land");
    expect(myItemsRouteFor(["parcel", "estate"])).toBe("/shop/my-items?section=land");
  });

  it("keeps the other shelves as they were", () => {
    expect(myItemsRouteFor(["wearable"])).toBe("/shop/my-items?section=wearables");
    expect(myItemsRouteFor(["emote", "emote"])).toBe("/shop/my-items?section=emotes");
    expect(myItemsRouteFor(["ens"])).toBe("/shop/my-items?section=names");
  });

  it("a mixed basket, or what has no shelf, keeps the default one", () => {
    expect(myItemsRouteFor(["wearable", "parcel"])).toBe("/shop/my-items");
    expect(myItemsRouteFor(["wearable", "emote"])).toBe("/shop/my-items");
    expect(myItemsRouteFor([null, undefined])).toBe("/shop/my-items");
    expect(myItemsRouteFor([])).toBe("/shop/my-items");
  });
});
