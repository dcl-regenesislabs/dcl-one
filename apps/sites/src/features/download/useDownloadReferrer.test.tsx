// @vitest-environment jsdom
import { cleanup, render } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { storeReferrer } from "@/core/lib/referrer";

import { useDownloadReferrer } from "./useDownloadReferrer";

vi.hoisted(() => {
  Object.assign(window, { __vite_plugin_react_preamble_installed__: true });
});

const INVITER = "0xabcdef0123456789abcdef0123456789abcdef01";
const OTHER = "0x1111111111111111111111111111111111111111";

function Probe({ fromQuery }: { fromQuery: string | null }) {
  const { referrer, ready } = useDownloadReferrer(fromQuery);
  return <output data-testid="probe" data-ready={String(ready)}>{referrer ?? ""}</output>;
}

afterEach(() => {
  cleanup();
  window.sessionStorage.clear();
  window.localStorage.clear();
  window.history.replaceState(null, "", "/download");
});

describe("useDownloadReferrer", () => {
  it("resolves a stored tab referrer when the query has none", () => {
    storeReferrer(INVITER);
    const { getByTestId } = render(<Probe fromQuery={null} />);
    expect(getByTestId("probe").getAttribute("data-ready")).toBe("true");
    expect(getByTestId("probe").textContent).toBe(INVITER);
  });

  it("prefers the query referrer over storage and ignores an invalid query", () => {
    storeReferrer(INVITER);
    window.history.replaceState(null, "", `/download?referrer=${OTHER}`);
    const { getByTestId, rerender } = render(<Probe fromQuery={OTHER} />);
    expect(getByTestId("probe").textContent).toBe(OTHER);

    window.history.replaceState(null, "", "/download?referrer=invalid");
    rerender(<Probe fromQuery={null} />);
    expect(getByTestId("probe").textContent).toBe("");
  });
});
