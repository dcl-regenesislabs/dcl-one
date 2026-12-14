import { createElement } from "react";
import { renderToString } from "react-dom/server";
import { MemoryRouter } from "react-router";
import { encodeFunctionData, erc20Abi, erc721Abi, maxUint256, parseAbi } from "viem";
import { describe, expect, it, vi } from "vitest";

import type { ShopWalletHost } from "@dcl/one-ui/apps/shop/session";

import { managedShopProvider } from "@/data/lib/auth/shop-wallet";
import { confirmIntent, intentProvider } from "@shop/market/lib/intentProvider";
import type { TransferIntent } from "@shop/market/lib/signingIntent";

import { useSitesShopHost } from "./host";

const ACCOUNT = "0x0000000000000000000000000000000000000B0B";
const POLYGON_MARKETPLACE_V3 = "0xe38ef22abe871513555cba89adfe45ab4f548ada";
const ATTACKER = "0x000000000000000000000000000000000000dead";

const approve = (spender: string, amount: bigint) => encodeFunctionData({ abi: erc20Abi, functionName: "approve", args: [spender as `0x${string}`, amount] });

/** A MANA meta-transaction as the Shop builds it, its chain in the domain's salt: by default, a price approved to the marketplace. */
function manaMetaTx(verifyingContract: string, chainId: number, functionSignature: string = approve(POLYGON_MARKETPLACE_V3, 10n ** 18n)) {
  return {
    types: {
      EIP712Domain: [
        { name: "name", type: "string" },
        { name: "version", type: "string" },
        { name: "verifyingContract", type: "address" },
        { name: "salt", type: "bytes32" },
      ],
      MetaTransaction: [
        { name: "nonce", type: "uint256" },
        { name: "from", type: "address" },
        { name: "functionSignature", type: "bytes" },
      ],
    },
    domain: { name: "(PoS) Decentraland MANA", version: "1", verifyingContract, salt: `0x${chainId.toString(16).padStart(64, "0")}` },
    primaryType: "MetaTransaction",
    message: { nonce: 1, from: ACCOUNT, functionSignature },
  };
}

describe("the managed wallet's signing seam for the Shop", () => {
  it("names its account and signs EIP-712 data through the in-app signer", async () => {
    const sign = vi.fn(async () => "0xsigned");
    const provider = managedShopProvider(ACCOUNT, sign);
    expect(await provider.request({ method: "eth_accounts" })).toEqual([ACCOUNT.toLowerCase()]);
    const typed = manaMetaTx("0xa1c57f48f0deb89f569dfbe6e2b7f46d33606fd4", 137);
    expect(await provider.request({ method: "eth_signTypedData_v4", params: [ACCOUNT, JSON.stringify(typed)] })).toBe("0xsigned");
    expect(sign).toHaveBeenCalledWith(typed, ACCOUNT.toLowerCase());
  });

  it("refuses typed data for anything but Decentraland's contracts on Polygon before the in-app signer sees it", async () => {
    const sign = vi.fn(async () => "0xsigned");
    const provider = managedShopProvider(ACCOUNT, sign);
    const request = (typed: unknown) => provider.request({ method: "eth_signTypedData_v4", params: [ACCOUNT, typeof typed === "string" ? typed : JSON.stringify(typed)] });
    // Ethereum's MANA, and a contract that isn't Decentraland's.
    await expect(request(manaMetaTx("0x0f5d2fb29fb7d3cfee444a200298f468908cc942", 1))).rejects.toMatchObject({ code: 4100 });
    await expect(request(manaMetaTx("0x000000000000000000000000000000000000dead", 137))).rejects.toMatchObject({ code: 4100 });
    await expect(request("{not json")).rejects.toMatchObject({ code: 4100 });
    expect(sign).not.toHaveBeenCalled();
  });

  it("refuses a MANA approval to anyone but Decentraland's contracts, or without limit, before the in-app signer sees it", async () => {
    const sign = vi.fn(async () => "0xsigned");
    const provider = managedShopProvider(ACCOUNT, sign);
    const POLYGON_MANA = "0xa1c57f48f0deb89f569dfbe6e2b7f46d33606fd4";
    const request = (typed: unknown) => provider.request({ method: "eth_signTypedData_v4", params: [ACCOUNT, JSON.stringify(typed)] });
    await expect(request(manaMetaTx(POLYGON_MANA, 137, approve(ATTACKER, maxUint256)))).rejects.toMatchObject({ code: 4100 });
    await expect(request(manaMetaTx(POLYGON_MANA, 137, approve(ATTACKER, 1n)))).rejects.toMatchObject({ code: 4100 });
    await expect(request(manaMetaTx(POLYGON_MANA, 137, approve(POLYGON_MARKETPLACE_V3, maxUint256)))).rejects.toMatchObject({ code: 4100 });
    expect(sign).not.toHaveBeenCalled();
  });

  it("signs a trade or an NFT transfer only through the operation the account confirmed", async () => {
    const sign = vi.fn(async () => "0xsigned");
    const check = vi.fn(async () => undefined);
    const provider = managedShopProvider(ACCOUNT, sign, check);
    const collection = "0x00000000000000000000000000000000000000c0";
    const friend = "0x00000000000000000000000000000000000000f1";
    const transfer = (to: string) =>
      manaMetaTx(collection, 137, encodeFunctionData({ abi: erc721Abi, functionName: "transferFrom", args: [ACCOUNT.toLowerCase() as `0x${string}`, to as `0x${string}`, 42n] }));
    const request = (wallet: typeof provider, typed: unknown) => wallet.request({ method: "eth_signTypedData_v4", params: [ACCOUNT, JSON.stringify(typed)] });
    // A plain request: refused whatever it moves, before the page-wide check or the signer see it.
    await expect(request(provider, transfer(friend))).rejects.toMatchObject({ code: 4100 });
    await expect(request(provider, { types: {}, domain: {}, primaryType: "Trade", message: {} })).rejects.toMatchObject({ code: 4100 });
    expect(check).not.toHaveBeenCalled();
    const confirmed: TransferIntent = { kind: "transfer", account: ACCOUNT, chainId: 137, contract: collection, tokenId: 42n, to: friend };
    // An intent the screen didn't confirm signs nothing, even with the right terms.
    await expect(request(intentProvider(provider, confirmed as never, () => true), transfer(friend))).rejects.toMatchObject({ code: 4100 });
    const bound = intentProvider(provider, confirmIntent(confirmed), () => true);
    await expect(request(bound, transfer(ATTACKER))).rejects.toMatchObject({ code: 4100 });
    expect(sign).not.toHaveBeenCalled();
    await expect(request(bound, transfer(friend))).resolves.toBe("0xsigned");
    // The page-wide check still runs on what the intent let through.
    expect(check).toHaveBeenCalledTimes(1);
    expect(sign).toHaveBeenCalledWith(transfer(friend), ACCOUNT.toLowerCase());
    // Once: the same confirmation never signs a second time.
    await expect(request(bound, transfer(friend))).rejects.toMatchObject({ code: 4100 });
    expect(sign).toHaveBeenCalledTimes(1);
  });

  it("never signs an older venue's order or bid: refused on a plain request and through any intent", async () => {
    const sign = vi.fn(async () => "0xsigned");
    const check = vi.fn(async () => undefined);
    const provider = managedShopProvider(ACCOUNT, sign, check);
    const legacy = parseAbi([
      "function createOrder(address nftAddress, uint256 assetId, uint256 priceInWei, uint256 expiresAt)",
      "function createOrder(uint256 assetId, uint256 priceInWei, uint256 expiresAt)",
      "function placeBid(address tokenAddress, uint256 tokenId, uint256 price, uint256 duration)",
      "function placeBid(address tokenAddress, uint256 tokenId, uint256 price, uint256 duration, bytes fingerprint)",
    ]);
    const nft = "0x00000000000000000000000000000000000000c0";
    const calls = [
      encodeFunctionData({ abi: legacy, functionName: "createOrder", args: [nft, 42n, 10n ** 18n, 1n] }),
      encodeFunctionData({ abi: legacy, functionName: "createOrder", args: [42n, 10n ** 18n, 1n] }),
      encodeFunctionData({ abi: legacy, functionName: "placeBid", args: [nft, 42n, 10n ** 18n, 1n] }),
      encodeFunctionData({ abi: legacy, functionName: "placeBid", args: [nft, 42n, 10n ** 18n, 1n, "0x"] }),
    ];
    // The venue's address is the page-wide check's to judge; the call alone is refused before it runs.
    const venue = "0x00000000000000000000000000000000000000e2";
    const request = (wallet: typeof provider, call: string) => wallet.request({ method: "eth_signTypedData_v4", params: [ACCOUNT, JSON.stringify(manaMetaTx(venue, 137, call))] });
    for (const call of calls) await expect(request(provider, call)).rejects.toMatchObject({ code: 4100 });
    expect(check).not.toHaveBeenCalled();
    const transfer: TransferIntent = { kind: "transfer", account: ACCOUNT, chainId: 137, contract: nft, tokenId: 42n, to: "0x00000000000000000000000000000000000000f1" };
    for (const call of calls) await expect(request(intentProvider(provider, confirmIntent(transfer), () => true), call)).rejects.toMatchObject({ code: 4100 });
    expect(sign).not.toHaveBeenCalled();
  });

  it("checks and signs one snapshot: an object the caller changes during the check is signed as it was checked", async () => {
    const sign = vi.fn(async () => "0xsigned");
    const typed = manaMetaTx("0xa1c57f48f0deb89f569dfbe6e2b7f46d33606fd4", 137);
    const checked = JSON.parse(JSON.stringify(typed));
    const check = vi.fn(async () => {
      // The caller swaps the approval while the check awaits.
      typed.message.functionSignature = approve(ATTACKER, maxUint256);
    });
    const provider = managedShopProvider(ACCOUNT, sign, check);
    await expect(provider.request({ method: "eth_signTypedData_v4", params: [ACCOUNT, typed] })).resolves.toBe("0xsigned");
    expect(sign).toHaveBeenCalledWith(checked, ACCOUNT.toLowerCase());
  });

  it("never signs for another account and sends nothing itself", async () => {
    const sign = vi.fn(async () => "0xsigned");
    const provider = managedShopProvider(ACCOUNT, sign);
    await expect(provider.request({ method: "eth_signTypedData_v4", params: ["0x0000000000000000000000000000000000000001", "{}"] })).rejects.toMatchObject({ code: 4100 });
    await expect(provider.request({ method: "eth_sendTransaction", params: [{}] })).rejects.toMatchObject({ code: 4200 });
    expect(sign).not.toHaveBeenCalled();
  });
});

describe("the Shop's wallet host in sites", () => {
  it("is still resolving while the page renders on the server, so a null identity is not taken for signed out", () => {
    let host: ShopWalletHost | null = null;
    function Probe() {
      host = useSitesShopHost();
      return null;
    }
    renderToString(createElement(MemoryRouter, null, createElement(Probe)));
    expect(host).toMatchObject({ identity: null, resolving: true });
  });
});
