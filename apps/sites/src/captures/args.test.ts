import { describe, expect, it } from "vitest";
import { parseCaptureArgs } from "../../../../library/ui/captures/options.ts";
import { sitesCaptureArgs } from "./args";

const OUT = "/captures";

describe("the Sites capture CLI's arguments", () => {
  describe("when --kit is not given", () => {
    it("should capture the buy flows with the runner's options as they are", () => {
      expect(sitesCaptureArgs([], OUT)).toEqual({ options: parseCaptureArgs([], OUT), search: "" });
      const args = ["--views", "shop/buy", "--scale", "1"];
      expect(sitesCaptureArgs(args, OUT)).toEqual({ options: parseCaptureArgs(args, OUT), search: "" });
    });

    it("should point views of the checkout kit at --kit", () => {
      expect(() => sitesCaptureArgs(["--views", "shop/kit"], OUT)).toThrow("captured with --kit");
      expect(() => sitesCaptureArgs(["--scale", "1", "--views", "shop/buy,shop/kit/head-credits"], OUT)).toThrow(
        "shop/kit/head-credits: the checkout kit's views are captured with --kit",
      );
    });
  });

  describe("when --kit stands between complete options", () => {
    it.each([
      [["--kit", "--scale", "1", "--views", "shop/kit"]],
      [["--scale", "1", "--kit", "--views", "shop/kit"]],
      [["--scale", "1", "--views", "shop/kit", "--kit"]],
    ])("should capture the kit with the other options of %j", (args) => {
      expect(sitesCaptureArgs(args, OUT)).toEqual({
        options: parseCaptureArgs(["--scale", "1", "--views", "shop/kit"], OUT),
        search: "kit",
      });
    });
  });

  describe("when --kit stands where an option's value belongs", () => {
    it("should leave it to the runner, which reports the missing value", () => {
      expect(() => sitesCaptureArgs(["--scale", "--kit", "1"], OUT)).toThrow("--scale needs a value");
      expect(() => sitesCaptureArgs(["--out", "--kit", "elsewhere"], OUT)).toThrow("--out needs a value");
    });
  });

  it("should keep the runner's checks of the other options", () => {
    expect(() => sitesCaptureArgs(["--kit", "--scale", "4"], OUT)).toThrow("--scale is 1, 2 or 3");
    expect(() => sitesCaptureArgs(["--kit", "--views"], OUT)).toThrow("--views needs a value");
    expect(() => sitesCaptureArgs(["--kit", "--unknown"], OUT)).toThrow("Unknown argument --unknown");
  });
});
