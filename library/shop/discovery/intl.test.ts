import { describe, expect, it } from "vitest";
import { format } from "./intl";

describe("format", () => {
  describe("when a plural arm carries a placeholder of its own", () => {
    it("should fill it in the same pass", () => {
      const message = "{repeat, plural, =0 {Nobody has bought twice} other {# came back, {pct}%}}";
      expect(format(message, { repeat: 29, pct: 39 })).toBe("29 came back, 39%");
      expect(format(message, { repeat: 0, pct: 0 })).toBe("Nobody has bought twice");
    });
  });

  describe("when a message has plain placeholders and plurals side by side", () => {
    it("should fill each one", () => {
      expect(format("{count, plural, one {# item} other {# items}} in {name}", { count: 2, name: "Neon" })).toBe("2 items in Neon");
    });
  });
});
