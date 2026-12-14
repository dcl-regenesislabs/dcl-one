// A purchase is bound by its call's selector alone (`boundKind`), wherever its domain points. That holds only while no
// other function the Shop, the creators or the in-world Shop could build a meta-transaction from shares one of those
// four selectors: one that did would be refused on a plain request, or worse, held to a purchase it isn't. This reads
// every contract ABI in Sites, the library and /play (each human-readable signature in their code, and the registry's
// ABIs) and holds each of the four selectors to its one function.
import { readdirSync, readFileSync } from "node:fs";
import { join, relative } from "node:path";
import { parseAbiItem, toFunctionSelector, type AbiFunction } from "viem";
import { describe, expect, it } from "vitest";

import { COLLECTION_STORE_ABI, CREDITS_MANAGER_ABI, MARKETPLACE_ABI } from "@shop/checkout/chain/abi";
import { PURCHASE_SELECTORS } from "@shop/market/lib/purchaseIntent";
import { ContractName, getContract } from "../creators/chain/contracts";

const REPO = join(__dirname, "../../../../../..");
const ROOTS = ["apps/sites/src", "apps/bevy-explorer/src/play", "library"];
const CHAINS = [1, 11155111, 137, 80002];

/** Every function signature written out in the code (`"function name(...)"`), with where it is. */
function writtenSignatures(): { path: string; item: AbiFunction }[] {
  const found: { path: string; item: AbiFunction }[] = [];
  for (const root of ROOTS) {
    for (const entry of readdirSync(join(REPO, root), { recursive: true, withFileTypes: true })) {
      if (!entry.isFile() || !/\.tsx?$/.test(entry.name) || /\.(test|spec)\.tsx?$/.test(entry.name)) continue;
      const path = relative(REPO, join(entry.parentPath, entry.name));
      if (/(^|\/)(node_modules|dist|build)\//.test(path)) continue;
      const code = readFileSync(join(REPO, path), "utf8");
      for (const [, signature] of code.matchAll(/["'`](function [A-Za-z_$][\w$]*\([^"'`]*\)[^"'`]*)["'`]/g)) {
        try {
          found.push({ path, item: parseAbiItem(signature!) as AbiFunction });
        } catch {
          // A signature that names a struct declared beside it: the library's ABIs below hold the tuple forms.
        }
      }
    }
  }
  return found;
}

/** The registry's contract on `chainId`, or null where the registry has no deployment of it. */
function deployedOn(name: ContractName, chainId: number): ReturnType<typeof getContract> | null {
  try {
    return getContract(name, chainId);
  } catch {
    return null;
  }
}

/** Every function of the registry's ABIs, on every chain it is deployed to. */
function registryFunctions(): { path: string; item: AbiFunction }[] {
  return Object.values(ContractName).flatMap((name) =>
    CHAINS.flatMap((chainId) => {
      const contract = deployedOn(name, chainId);
      if (!contract) return [];
      const abi = contract.abi as readonly { type: string }[];
      return (abi.filter((item) => item.type === "function") as AbiFunction[]).map((item) => ({ path: `registry ${name}`, item }));
    }),
  );
}

const LIBRARY = ([...CREDITS_MANAGER_ABI, ...COLLECTION_STORE_ABI, ...MARKETPLACE_ABI] as readonly AbiFunction[])
  .filter((item) => item.type === "function")
  .map((item) => ({ path: "@shop/checkout/chain/abi", item }));

const ALL = [...writtenSignatures(), ...registryFunctions(), ...LIBRARY];

// The one function each purchase selector is.
const PURCHASES: Record<string, string> = { "0x1863572d": "useCredits", "0xa4fdc78a": "buy", "0x961a547e": "accept", "0xad1e8700": "acceptWithCoupon" };

describe("the selectors a purchase is bound by", () => {
  it("are the four the check reads", () => {
    expect([...PURCHASE_SELECTORS].sort()).toEqual(Object.keys(PURCHASES).sort());
  });

  it("reads the ABIs it holds them against", () => {
    // Enough to notice the walk finding nothing: the registry's ABIs and the code's written signatures both.
    expect(registryFunctions().length).toBeGreaterThan(100);
    expect(writtenSignatures().length).toBeGreaterThan(50);
  });

  it.each(Object.entries(PURCHASES))("give %s to %s alone, in every ABI", (selector, name) => {
    const holders = ALL.filter(({ item }) => toFunctionSelector(item) === selector);
    expect(holders.length).toBeGreaterThan(0);
    expect(holders.filter(({ item }) => item.name !== name).map(({ path, item }) => `${path}: ${item.name}`)).toEqual([]);
  });
});
