// @vitest-environment jsdom
import "../../test-setup";
import { render, screen } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { afterEach, describe, expect, it, vi } from "vitest";

const profile = vi.hoisted(() => ({ state: { profile: null as null | { name: string; picture: string | null; claimed: boolean | null }, loading: true } }));
vi.mock("@dcl/one-ui/apps/shop/useShopProfiles", () => ({ useCreatorProfile: () => profile.state }));

import { DetailCreator } from "./DetailBadges";

const CREATOR = "0x4e9c4a2502fdf71e93ed8ed6ca9ddbd891d6f295";

afterEach(() => {
  profile.state = { profile: null, loading: true };
});

describe("the item page's creator badge", () => {
  it("holds its place with a skeleton while the profile is on its way, instead of showing the address", () => {
    render(
      <MemoryRouter>
        <DetailCreator address={CREATOR} />
      </MemoryRouter>,
    );
    expect(screen.getByTestId("creator-loading")).toBeTruthy();
    expect(screen.queryByTestId("creator-display")).toBeNull();
  });

  it("shows the creator's name once the profile lands", () => {
    profile.state = { profile: { name: "doki3D", picture: null, claimed: true }, loading: false };
    render(
      <MemoryRouter>
        <DetailCreator address={CREATOR} />
      </MemoryRouter>,
    );
    expect(screen.queryByTestId("creator-loading")).toBeNull();
    expect(screen.getByTestId("creator-display").textContent).toBe("Doki3D");
  });

  it("keeps the cart's small badge as it was: no skeleton there", () => {
    render(
      <MemoryRouter>
        <DetailCreator address={CREATOR} size="sm" />
      </MemoryRouter>,
    );
    expect(screen.queryByTestId("creator-loading")).toBeNull();
    expect(screen.getByTestId("creator-display")).toBeTruthy();
  });
});
