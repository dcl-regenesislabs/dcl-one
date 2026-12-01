import { describe, expect, it } from "vitest";

import { loader } from "./auth.$";

describe("/auth and unknown /auth/… paths", () => {
  it("send the visitor to the sign-in page, which moves a signed-in one on", () => {
    let thrown: unknown;
    try {
      loader();
    } catch (err) {
      thrown = err;
    }
    expect(thrown).toBeInstanceOf(Response);
    const response = thrown as Response;
    expect(response.status).toBe(302);
    expect(response.headers.get("Location")).toBe("/auth/login");
  });
});
