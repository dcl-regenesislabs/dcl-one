import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

let nodeAbout: typeof import("./node-network.server").nodeAbout;
let about: () => Response;
let reads: number;

beforeEach(async () => {
  vi.resetModules();
  vi.useFakeTimers();
  reads = 0;
  vi.stubGlobal(
    "fetch",
    vi.fn(async () => {
      reads += 1;
      return about();
    }),
  );
  ({ nodeAbout } = await import("./node-network.server"));
});

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const answering = (networkId: number, lambdas?: unknown) => () =>
  new Response(JSON.stringify({ configurations: { networkId }, ...(lambdas === undefined ? {} : { lambdas }) }), {
    headers: { "content-type": "application/json" },
  });

describe("when the server asks the node about itself", () => {
  describe("and the node answers", () => {
    beforeEach(() => {
      about = answering(11155111, { publicUrl: "https://node.example.org/lambdas" });
    });

    it("should give the network id of its about answer", async () => {
      await expect(nodeAbout()).resolves.toMatchObject({ networkId: 11155111 });
    });

    it("should give the lambdas address it publishes, which its builder accepts as its own", async () => {
      await expect(nodeAbout()).resolves.toMatchObject({ lambdasUrl: "https://node.example.org/lambdas" });
    });

    it("should ask the node only once", async () => {
      await nodeAbout();
      await nodeAbout();
      expect(reads).toBe(1);
    });

    it("should ask again once what it read is ten minutes old, so a node that moved is noticed", async () => {
      await nodeAbout();
      about = answering(1, { publicUrl: "https://moved.example.org/lambdas" });
      vi.advanceTimersByTime(600_000);
      await expect(nodeAbout()).resolves.toEqual({
        networkId: 1,
        lambdasUrl: "https://moved.example.org/lambdas",
      });
      expect(reads).toBe(2);
    });

    it("should keep what it read while a refresh fails", async () => {
      await nodeAbout();
      about = () => new Response("down", { status: 503 });
      vi.advanceTimersByTime(600_000);
      await expect(nodeAbout()).resolves.toMatchObject({ networkId: 11155111 });
    });
  });

  describe("and the node publishes no lambdas address", () => {
    beforeEach(() => {
      about = answering(1);
    });

    it("should still give its network, with no address", async () => {
      await expect(nodeAbout()).resolves.toEqual({ networkId: 1, lambdasUrl: undefined });
    });
  });

  describe("and two requests ask before the node has answered", () => {
    let answers: Promise<unknown[]>;

    beforeEach(() => {
      about = answering(1);
      answers = Promise.all([nodeAbout(), nodeAbout()]);
    });

    it("should answer both with the node's network", async () => {
      await expect(answers).resolves.toEqual([{ networkId: 1, lambdasUrl: undefined }, { networkId: 1, lambdasUrl: undefined }]);
    });

    it("should read the node once, not once per request", async () => {
      await answers;
      expect(reads).toBe(1);
    });
  });

  describe("and the node answers unhealthy, as a node whose content sync is behind does", () => {
    beforeEach(() => {
      about = () =>
        new Response(JSON.stringify({ configurations: { networkId: 11155111 } }), {
          status: 503,
          headers: { "content-type": "application/json" },
        });
    });

    it("should give the network id its answer carries, since that is static config", async () => {
      await expect(nodeAbout()).resolves.toMatchObject({ networkId: 11155111 });
    });
  });

  describe("and the node fails", () => {
    beforeEach(() => {
      about = () => new Response("down", { status: 503 });
    });

    it("should give nothing", async () => {
      await expect(nodeAbout()).resolves.toBeUndefined();
    });

    it("should not ask again for ten seconds, then learn the network once the node answers", async () => {
      await nodeAbout();
      const failedReads = reads;
      about = answering(1);
      await expect(nodeAbout()).resolves.toBeUndefined();
      expect(reads).toBe(failedReads);
      vi.advanceTimersByTime(10_000);
      await expect(nodeAbout()).resolves.toMatchObject({ networkId: 1 });
    });
  });
});
