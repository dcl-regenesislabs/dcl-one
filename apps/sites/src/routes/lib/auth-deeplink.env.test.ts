import { describe, expect, it } from "vitest";

import { dclEnvForHost, getExplorerDeeplink, getSigninDeeplink } from "./auth-deeplink";

const REQUEST_ID = "123e4567-e89b-42d3-a456-426614174000";
const IDENTITY_ID = "9b2c1a1e-4c3d-4f5e-8a6b-7c8d9e0f1a2b";

describe("the environment a deep link names", () => {
  it("is zone on decentraland.zone and none anywhere else", () => {
    expect(dclEnvForHost("decentraland.zone")).toBe("zone");
    expect(dclEnvForHost("auth.decentraland.zone")).toBe("zone");
    expect(dclEnvForHost("Decentraland.Zone:443")).toBe("zone");
    for (const host of ["decentraland.org", "dcl.dev", "localhost:5173", "decentraland.today", "notdecentraland.zone", ""]) {
      expect(dclEnvForHost(host)).toBeNull();
    }
  });

  it("rides on both links from a zone host, first, as upstream's do, and stays off dcl.dev's", () => {
    expect(getSigninDeeplink(undefined, IDENTITY_ID, true, REQUEST_ID, "decentraland.zone")).toBe(
      `decentraland://open?signin=${IDENTITY_ID}&dclenv=zone&bridgeOnly=true&authRequestId=${REQUEST_ID}`,
    );
    expect(getExplorerDeeplink(undefined, true, null, "decentraland.zone")).toBe("decentraland://?dclenv=zone&bridgeOnly=true");
    expect(getSigninDeeplink(undefined, IDENTITY_ID, false, REQUEST_ID, "dcl.dev")).toBe(
      `decentraland://open?signin=${IDENTITY_ID}&authRequestId=${REQUEST_ID}`,
    );
  });
});
