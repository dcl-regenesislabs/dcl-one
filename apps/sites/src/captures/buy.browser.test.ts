// @vitest-environment node
// Every buy flow (flows.tsx) walked by library/ui's capture runner over the Sites target, at both viewports and scale 1:
// each step shows its texts and each flow does what it says it does, or the run fails naming the flow and step. One
// Polygon flow and one Ethereum flow, walked again from a fresh page, draw the same files in the same order. A flow that
// sends one thing elsewhere, or loses one press (flows.tsx's controls), fails on its effects, or at the step whose
// picked row it lost.
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { capture } from "../../../../library/ui/captures/runner.ts";
import { parseCaptureArgs } from "../../../../library/ui/captures/options.ts";
import { sitesTarget } from "./target";

/** The buy matrix: Polygon P0–P11, Ethereum E1–E4 and the Ethereum item route, by account and outcome. */
const FLOWS = [
  "shop/buy/polygon-web2-credits",
  "shop/buy/polygon-signed-out",
  "shop/buy/polygon-web2-short",
  "shop/buy/polygon-web2-mana",
  "shop/buy/polygon-web3-credits",
  "shop/buy/polygon-web3-mana",
  "shop/buy/polygon-web3-split",
  "shop/buy/polygon-reverted",
  "shop/buy/polygon-relay-down",
  "shop/buy/polygon-repriced",
  "shop/buy/polygon-sold",
  "shop/buy/polygon-outage",
  "shop/buy/ethereum-web3",
  "shop/buy/ethereum-other-network",
  "shop/buy/ethereum-declined",
  "shop/buy/ethereum-reverted",
  "shop/buy/ethereum-item",
  "shop/buy/ethereum-web2",
];

// Each test builds the page and walks its flows. Its limit stays well under the 10 minutes of CI's "Run Sites browser
// tests" step, so a run that hangs fails here, naming the test, with time left for the job to report it.
const RUN_TIMEOUT = 240_000;

let scratch: string;
beforeAll(async () => {
  scratch = await mkdtemp(path.join(tmpdir(), "sites-captures-"));
});
afterAll(() => rm(scratch, { recursive: true, force: true }));

const run = (out: string, views?: readonly string[], { viewports = "desktop,mobile", search = "" } = {}) =>
  capture(
    parseCaptureArgs(["--scale", "1", "--viewports", viewports, ...(views ? ["--views", views.join(",")] : [])], path.join(scratch, out)),
    { target: sitesTarget, log: () => undefined, search },
  );

describe("the Shop's buy flows", () => {
  it(
    "should walk every flow at each viewport, each step showing its texts and each flow doing what it says",
    async () => {
      const manifest = await run("all");
      expect(manifest.target).toBe("sites");
      for (const viewport of ["desktop", "mobile"]) {
        const walked = [...new Set(manifest.captures.filter((entry) => entry.viewport === viewport).map((entry) => entry.flow))];
        expect(walked).toEqual(FLOWS);
      }
      // Each flow's last step carries what it did: the runner compared it with the flow's own `effects`.
      const ends = manifest.captures.filter((entry, index, all) => all[index + 1]?.flow !== entry.flow);
      expect(ends).toHaveLength(FLOWS.length * 2);
      for (const end of ends) expect(end.effects, `${end.viewport} ${end.flow}`).toBeDefined();
    },
    RUN_TIMEOUT,
  );

  it(
    "should draw a Polygon and an Ethereum flow the same when walked again from a fresh page",
    async () => {
      const views = ["shop/buy/polygon-web2-credits", "shop/buy/ethereum-web3"];
      const drawn = async (out: string) => (await run(out, views)).captures.map((entry) => `${entry.file} ${entry.sha256}`);
      const first = await drawn("first");
      expect(first.length).toBeGreaterThan(views.length * 2);
      expect(await drawn("second")).toEqual(first);
    },
    RUN_TIMEOUT,
  );

  it(
    "should draw each width the same whichever width runs first, with each tap and click walked through",
    async () => {
      // The cart's flow taps and clicks Add, Checkout and Buy. A phone's tap leaves its control pressed for a moment,
      // and a phone before a desktop left touch input on for it; either one changed the images from run to run.
      const views = ["shop/buy/ethereum-item"];
      const drawn = async (out: string, viewports: string) =>
        (await run(out, views, { viewports })).captures.map((entry) => `${entry.file} ${entry.sha256}`).sort();
      const first = await drawn("desktop-first", "desktop,mobile");
      expect(first.some((entry) => entry.startsWith("desktop/"))).toBe(true);
      expect(first.some((entry) => entry.startsWith("mobile/"))).toBe(true);
      expect(await drawn("mobile-first", "mobile,desktop")).toEqual(first);
    },
    RUN_TIMEOUT,
  );

  it.each([
    ["the Ethereum order sent to another contract", "shop/control/destination", "step 5 (complete)", '"to":"0x8e5600000000000000000000000000000000d539"'],
    ["a purchase signed for another chain", "shop/control/relay-chain", "step 4 (complete)", '"chain":1,'],
    ["a purchase of another collection with the same first and last digits", "shop/control/collection", "step 4 (complete)", '"collection":"0x0000ffffffffffffffffffffffffffffffffc011"'],
    ["a Checkout press that never reaches the cart", "shop/control/dead-checkout", "step 4 (refused)", '"repriced":true'],
  ])(
    "should refuse %s, on its effects",
    async (_, flow, step, sent) => {
      const failure = await run("control", [flow], { viewports: "desktop", search: "controls" }).then(
        () => null,
        (error: unknown) => error,
      );
      expect(failure).toBeInstanceOf(Error);
      const message = (failure as Error).message;
      expect(message).toContain(`desktop ${flow} ${step}: the flow did `);
      // What it did names the changed value; what it should have done does not.
      const [did, expected] = message.split(", not ");
      expect(did).toContain(sent);
      expect(expected).not.toContain(sent);
    },
    RUN_TIMEOUT,
  );

  it.each([
    ["an email account's", "shop/control/unpicked-mana-web2"],
    ["a wallet's", "shop/control/unpicked-mana-web3"],
  ])(
    "should refuse %s MANA row a press never picks at the step that picks it, before Buy, at both widths",
    async (_, flow) => {
      for (const viewport of ["desktop", "mobile"]) {
        const failure = await run("control", [flow], { viewports: viewport, search: "controls" }).then(
          () => null,
          (error: unknown) => error,
        );
        expect(failure, viewport).toBeInstanceOf(Error);
        expect((failure as Error).message, viewport).toContain(
          `${viewport} ${flow} step 3 (mana): checkbox /^polygon mana/i in [role="dialog"], dialog is not checked`,
        );
      }
    },
    RUN_TIMEOUT,
  );
});
