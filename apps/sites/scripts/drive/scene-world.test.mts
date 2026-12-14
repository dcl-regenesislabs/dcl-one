import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { describe, expect, it, beforeEach, afterEach, vi } from "vitest";

import { redact, secretsOf } from "../../../../rendering/bevy-explorer/source/local-harness/web-driver/driver.mjs";
import { createRedactor, identity, owner, parseArgs, publishTools, sceneCli, sceneCliExecutable, vendoredOutdated } from "./scene-world.mts";

describe("when scene-world prints what a sign-in line touched", () => {
  let dir: string;
  let line: string;
  let key: string;
  let redactor: ReturnType<typeof createRedactor>;

  beforeEach(async () => {
    dir = fs.mkdtempSync(path.join(os.tmpdir(), "scene-world-"));
    const kept = await owner(path.join(dir, "owner.json"));
    key = kept.ephemeralKey;
    line = `/hud_login ${identity(kept)} --name SceneOwner --look 1 --realm ${kept.address}.dcl.eth --position 0,0`;
    redactor = createRedactor(redact, secretsOf);
    redactor.add(line);
  });

  afterEach(() => {
    fs.rmSync(dir, { recursive: true, force: true });
  });

  it("should mask the identity in an error that quotes the line", () => {
    const printed = redactor.clean(`\`${line}\` did not finish within 120000 ms`);
    expect(printed).not.toContain(identity(JSON.parse(fs.readFileSync(path.join(dir, "owner.json"), "utf8"))));
    expect(printed).toContain("<redacted>");
  });

  it("should never print the owner's ephemeral key", () => {
    expect(redactor.clean(line)).not.toContain(key.slice(2));
  });

  it("should leave a line without an identity as it is", () => {
    redactor.add("/media_state");
    expect(redactor.clean("/media_state answered")).toBe("/media_state answered");
  });
});

describe("when scene-world reads its flags", () => {
  let scene: string;

  beforeEach(() => {
    scene = fs.mkdtempSync(path.join(os.tmpdir(), "scene-world-"));
    fs.writeFileSync(path.join(scene, "scene.json"), "{}");
  });

  afterEach(() => {
    fs.rmSync(scene, { recursive: true, force: true });
  });

  it("should build with neither checkout builder by default", () => {
    expect(parseArgs(["--scene", scene])).toMatchObject({ checkoutSdk: false, checkoutBuilder: false });
  });

  it("should take --checkout-builder", () => {
    expect(parseArgs(["--scene", scene, "--checkout-builder"]).checkoutBuilder).toBe(true);
  });

  describe("and both --checkout-sdk and --checkout-builder are given", () => {
    it("should refuse them", () => {
      expect(() => parseArgs(["--scene", scene, "--checkout-sdk", "--checkout-builder"])).toThrow(/pick one/);
    });
  });
});

describe("when scene-world picks the dcl-scene-cli for --checkout-builder", () => {
  let build: ReturnType<typeof vi.fn<() => string>>;

  beforeEach(() => {
    build = vi.fn(() => "/checkout/services/catalyst/target/release/dcl-scene-cli");
  });

  describe("and DCL_SCENE_CLI names a binary", () => {
    it("should use that binary without building", () => {
      expect(sceneCli({ DCL_SCENE_CLI: "/opt/example/dcl-scene-cli" }, build)).toMatchObject({ bin: "/opt/example/dcl-scene-cli" });
      expect(build).not.toHaveBeenCalled();
    });
  });

  describe("and DCL_SCENE_CLI is not set", () => {
    it("should build the checkout's own, never one on the PATH", () => {
      expect(sceneCli({ PATH: "/opt/example/bin" }, build).bin).toBe("/checkout/services/catalyst/target/release/dcl-scene-cli");
    });
  });
});

describe("when scene-world reads cargo's messages", () => {
  it("should return the dcl-scene-cli executable", () => {
    const messages = [
      JSON.stringify({ reason: "compiler-artifact", target: { name: "dcl-scene-build" }, executable: null }),
      JSON.stringify({ reason: "compiler-artifact", target: { name: "dcl-scene-cli" }, executable: "/example/target/release/dcl-scene-cli" }),
      JSON.stringify({ reason: "build-finished", success: true }),
    ].join("\n");
    expect(sceneCliExecutable(messages)).toBe("/example/target/release/dcl-scene-cli");
  });

  it("should return nothing when no executable was reported", () => {
    expect(sceneCliExecutable(JSON.stringify({ reason: "build-finished", success: true }))).toBeNull();
  });
});

describe("when scene-world reads the CLI's report of a scene's vendored packages", () => {
  it("should call them current when each kept version is the archive's", () => {
    expect(vendoredOutdated(JSON.stringify({ kept: [{ name: "@dcl/sdk", version: "7.29.1", archiveVersion: "7.29.1" }], stoppedExtraction: false }))).toBe(false);
  });

  it("should call them out of date when a kept version differs", () => {
    expect(vendoredOutdated(JSON.stringify({ kept: [{ name: "@dcl/sdk", version: "7.0.0", archiveVersion: "7.29.1" }], stoppedExtraction: false }))).toBe(true);
  });

  it("should call them out of date after a stopped install", () => {
    expect(vendoredOutdated(JSON.stringify({ kept: [], stoppedExtraction: true }))).toBe(true);
  });
});

describe("when scene-world finds the packages that publish a scene", () => {
  let dir: string;
  let scene: string;
  let checkout: string;

  const pack = (root: string, name: string, file: string) => {
    const pkg = path.join(root, name);
    fs.mkdirSync(path.dirname(path.join(pkg, file)), { recursive: true });
    fs.writeFileSync(path.join(pkg, "package.json"), JSON.stringify({ name, main: "index.js" }));
    fs.writeFileSync(path.join(pkg, file), "module.exports = {};");
  };

  beforeEach(() => {
    dir = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "scene-world-")));
    scene = path.join(dir, "scene");
    checkout = path.join(dir, "sdk-commands");
    fs.mkdirSync(scene);
    fs.writeFileSync(path.join(scene, "package.json"), "{}");
  });

  afterEach(() => {
    fs.rmSync(dir, { recursive: true, force: true });
  });

  describe("and the scene has its own", () => {
    beforeEach(() => {
      pack(path.join(scene, "node_modules"), "@dcl/sdk-commands", "dist/logic/project-files.js");
      pack(path.join(scene, "node_modules"), "@dcl/hashing", "index.js");
    });

    it("should hash with the scene's", () => {
      expect(publishTools(scene, checkout).hashing()).toBe(path.join(scene, "node_modules/@dcl/hashing/index.js"));
    });
  });

  describe("and only the checkout's sdk-commands is built", () => {
    beforeEach(() => {
      pack(dir, "sdk-commands", "dist/logic/project-files.js");
      pack(path.join(checkout, "node_modules"), "@dcl/hashing", "index.js");
      vi.spyOn(process.stderr, "write").mockReturnValue(true);
    });

    afterEach(() => {
      vi.restoreAllMocks();
    });

    it("should hash with the @dcl/hashing the checkout's sdk-commands links", () => {
      expect(publishTools(scene, checkout).hashing()).toBe(path.join(checkout, "node_modules/@dcl/hashing/index.js"));
    });
  });

  describe("and neither the scene nor the checkout has them", () => {
    it("should say how to build the checkout's", () => {
      expect(() => publishTools(scene, checkout)).toThrow("(cd library/js-sdk-toolchain && make install build)");
    });
  });
});
