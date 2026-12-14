// @vitest-environment jsdom
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

vi.hoisted(() => {
  Object.assign(window, { __vite_plugin_react_preamble_installed__: true });
});

vi.mock("@/data/lib/auth/use-profile-name", () => ({ useProfileIdentity: () => ({ name: null, avatarUrl: null }) }));

import type { TransferReview } from "./auth-transfer";
import { TransferOutcome } from "./auth-transfer-views";

const TIP: TransferReview = {
  kind: "tip",
  amount: "10",
  recipient: "0x00000000000000000000000000000000000000aa",
  chainId: 137,
  place: { name: "Example Plaza", imageUrl: "", location: { kind: "genesis", position: "7,7" } },
  facts: [],
};

afterEach(cleanup);

describe("a tip whose recipient has one place", () => {
  it("says the place is listed with the account as its owner or creator, never that the account deployed or made it", () => {
    render(<TransferOutcome review={TIP} outcome="sent" />);
    const details = screen.getByTestId("place-details").textContent ?? "";
    expect(screen.getByTestId("place-location").textContent).toBe("Genesis City 7,7");
    expect(details).toContain("The place shown above is listed with this account as its owner or creator.");
    expect(details).toContain("That listing doesn't prove who made it");
    expect(details).not.toMatch(/deployed/i);
    // The served creator is a deployer's claim or an upstream owner, so the warning to check the location stays.
    expect(details).toContain("check the location against where you are");
  });
});
