import { describe, expect, it } from "vitest";

import { loginPath, safeRedirectTarget } from "./redirect";

const HERE = new URL("https://decentraland.org/auth/login?redirectTo=%2Fshop");
const LOCAL = new URL("http://127.0.0.1:5212/auth/login");

describe("where sign-in returns the reader", () => {
  it("keeps a path, or an absolute URL on this origin, as a path with its query and fragment", () => {
    expect(safeRedirectTarget("/shop/items?sortBy=newest#top", HERE)).toBe("/shop/items?sortBy=newest#top");
    expect(safeRedirectTarget("https://decentraland.org/marketplace", HERE)).toBe("/marketplace");
    // A nested, already-encoded value survives: the parameter is decoded once, by the URL parser.
    expect(safeRedirectTarget("/play?realm=foo%2Fbar", HERE)).toBe("/play?realm=foo%2Fbar");
  });

  it("sends anything off this site, or over a weaker scheme, home", () => {
    for (const bad of [
      "https://evil.example/steal",
      "//evil.example/steal",
      "/\\evil.example/steal",
      "https://decentraland.org.evil.example/",
      "https://decentraland.org@evil.example/",
      "http://decentraland.org/shop",
      "https://decentraland.org:8443/shop",
      "javascript:alert(1)",
      "data:text/html,hi",
    ]) {
      expect(safeRedirectTarget(bad, HERE), bad).toBe("/");
    }
    expect(safeRedirectTarget(null, HERE)).toBe("/");
    expect(safeRedirectTarget("", HERE)).toBe("/");
  });

  it("never answers a path another parser would read as a host", () => {
    for (const bad of ["https://decentraland.org//evil.example/x", "https://decentraland.org/\\evil.example", "///evil.example"]) {
      expect(safeRedirectTarget(bad, HERE), bad).toBe("/");
    }
  });

  it("allows absolute HTTP URLs on loopback, on the page's exact port", () => {
    expect(safeRedirectTarget("http://127.0.0.1:5212/shop", LOCAL)).toBe("/shop");
    expect(safeRedirectTarget("http://127.0.0.1:9999/shop", LOCAL)).toBe("/");
    expect(safeRedirectTarget("http://127.0.0.1/shop", LOCAL)).toBe("/");
    expect(safeRedirectTarget("/shop", LOCAL)).toBe("/shop");
  });

  it("allows a relative return path on a LAN preview while keeping its origin", () => {
    const lan = new URL("http://192.0.2.1:5212/auth/login");
    expect(safeRedirectTarget("/report?reported_address=0x123#evidence", lan)).toBe("/report?reported_address=0x123#evidence");
    expect(safeRedirectTarget("http://192.0.2.1:5212/report", lan)).toBe("/");
    expect(safeRedirectTarget("/\\other.example/report", lan)).toBe("/");
    expect(safeRedirectTarget("//192.0.2.1:9999/report", lan)).toBe("/");
  });

  it("builds the sign-in link with the return path encoded once", () => {
    expect(loginPath("/shop/items?a=1&b=2")).toBe("/auth/login?redirectTo=%2Fshop%2Fitems%3Fa%3D1%26b%3D2");
  });

  it("carries a validated referrer on the sign-in link when supplied", () => {
    const inviter = "0xabcdef0123456789abcdef0123456789abcdef01";
    expect(loginPath("/download", { referrer: inviter })).toBe(
      `/auth/login?redirectTo=%2Fdownload&referrer=${inviter}`,
    );
    expect(loginPath("/download", { referrer: null })).toBe("/auth/login?redirectTo=%2Fdownload");
  });
});
