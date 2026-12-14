// @vitest-environment jsdom
import "../test-setup";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import LandManaModal, { LAND_MANA_MODAL_KEY } from "./LandManaModal";

// 1 MANA = $0.10: USD wei = MANA wei × rate / 10^decimals.
vi.mock("../credits/hooks", () => ({ useManaRate: () => ({ data: { rate: 1n, decimals: 1 } }) }));

function renderModal() {
  const client = new QueryClient();
  return render(
    <QueryClientProvider client={client}>
      <LandManaModal />
    </QueryClientProvider>,
  );
}

afterEach(() => {
  window.localStorage.removeItem(LAND_MANA_MODAL_KEY);
});

describe("LandManaModal", () => {
  it("explains that LAND is bought with MANA, with today's MANA price", async () => {
    renderModal();
    const dialog = await screen.findByRole("dialog", { name: "Buy LAND with MANA" });
    expect(dialog).toHaveTextContent("LAND can only be purchased with MANA, Decentraland's cryptocurrency.");
    expect(dialog).toHaveTextContent("1 MANA");
    expect(dialog).toHaveTextContent("$USD 0.10");
    expect(screen.queryByRole("button", { name: "Close" })).toBeNull();
  });

  it("closes on Explore lands and opens again on the next visit while the box is unticked", async () => {
    const first = renderModal();
    fireEvent.click(await screen.findByRole("button", { name: "Explore lands" }));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(window.localStorage.getItem(LAND_MANA_MODAL_KEY)).toBeNull();
    first.unmount();
    renderModal();
    expect(await screen.findByRole("dialog", { name: "Buy LAND with MANA" })).toBeInTheDocument();
  });

  it("stays closed on later visits once closed with Don't show this again ticked", async () => {
    const first = renderModal();
    fireEvent.click(await screen.findByRole("checkbox", { name: "Don’t show this again" }));
    fireEvent.click(screen.getByRole("button", { name: "Explore lands" }));
    expect(window.localStorage.getItem(LAND_MANA_MODAL_KEY)).toBe("1");
    first.unmount();
    renderModal();
    await Promise.resolve();
    expect(screen.queryByRole("dialog")).toBeNull();
  });
});
