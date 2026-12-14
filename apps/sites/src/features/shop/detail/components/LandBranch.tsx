// from: marketplace@3bf3662f:webapp/src/components/AssetPage/{AssetPage.tsx (renderNFTAssetPage),
// BaseDetail/BaseDetail.tsx, ParcelDetail/ParcelDetail.tsx, EstateDetail/EstateDetail.tsx,
// EstateDetail/ParcelCoordinates/ParcelCoordinates.tsx, OnBack/OnBack.tsx, Title/Title.tsx, JumpIn/JumpIn.tsx,
// Description/Description.tsx, Owner/Owner.tsx, ProximityHighlights/ProximityHighlights.tsx,
// Highlight/Highlight.tsx, SaleRentActionBox/SaleRentActionBox.tsx}, webapp/src/components/Coordinate/Coordinate.tsx,
// webapp/src/components/DetailsBox/{DetailsBox.tsx,Info/Info.tsx,DetailsRow/{Type,Expiration}/*.tsx},
// webapp/src/components/BidButton/BidButton.tsx, AssetPage/{BidList/BidList.tsx,
// TransactionHistory/{TransactionHistory,utils}.tsx, RentalHistory/{RentalHistory,utils}.tsx,
// SaleRentActionBox/PeriodsDropdown/PeriodsDropdown.tsx}, components/Bid/Bid.tsx,
// components/Table/{TableContainer,TableContent}/*.tsx; icons vendored from webapp/src/images into landbranch-assets/.
// Copyright 2020 Metaverse Holdings Ltd. (marketplace), Apache-2.0.

import { Button, CopyFeedback, EmptyState, GeneralCalendar, GeneralEthereum, GeneralInfoButton, GeneralMapPin, MenusShare, ShopManaMark, ShopOffer, Tabs, TabsBar, Tag, useShopQuery } from "@dcl/one-ui";
import { useContext, useEffect, useId, useMemo, useRef, useState, type MouseEvent, type ReactNode } from "react";
import { Link, useNavigate } from "react-router";
import { QueryClientContext } from "@tanstack/react-query";

import type { NftResult } from "@catalyst-api/market/NftResult";
import { landTokenId } from "@shop/land/contracts";
import { EstateUpgradeWarning } from "../../land/LandSections";
import { fetchNftResult, indexOutage, landData, landParcels, type LandNftData } from "@shop/land/api";
import { landChainId } from "@/data/lib/shop/land-chain";
import { landCategoryOf, landNetwork } from "@shop/land/contracts";
import { isEstateListingAffectedByUpgrade } from "@shop/land/estate";
import { dateText, epochMs, ManaName, manaText } from "../../land/format";
import { distanceText, estateProximity, parcelProximity, proximityIndex, type Proximity } from "@shop/land/proximity";
import {
  canBeClaimed,
  hasRentalEnded,
  isHeldByRentals,
  isOwnedBy,
  isRentalExecuted,
  isRentalOpen,
  maxPriceOfPeriods,
  rentalEndDate,
  type RentalListing,
} from "@shop/land/rentalTerms";
import { fetchRentalListings } from "@shop/land/rentalListings";
import { fetchBidsByAsset } from "@shop/market/lib/api";
import type { Bid, Sale } from "@shop/market/lib/api";
import type { Tiles } from "@shop/land/tiles";
import { fetchTiles } from "../../land/tiles";
import { sameAddress, shortAddress } from "@shop/model/address";
import { parseManaWei, type ManaWei } from "@shop/model/money";
import { SHOP_BASE } from "@shop/route-aliases";
import { shopPath } from "@shop/route-pages";
import { useProfile } from "@dcl/one-ui/apps/shop/useShopProfiles";
import { useSeo } from "../../discovery/catalogue-document";

import { useManaRate } from "../../credits/hooks";
import { manaWeiToUsdCents } from "@shop/checkout/lib/currency";
import { useShopWallet } from "@dcl/one-ui/apps/shop/wallet-account";
import { marketplaceSession } from "@shop/market/access-rule";
import LegacyOrderBuy from "./LegacyOrderBuy";
import LandAtlas from "./LandAtlas";
import LandTradeBuy from "./LandTradeBuy";
import LandNearby from "./LandNearby";
import LandPreview from "./LandPreview";
import LandTokenSkeleton from "./LandTokenSkeleton";
import LandUses from "./LandUses";
import { landFootprint, nearestPlaza, nearText, roadAccessText, roadSides } from "../../land/landFacts";
import estateTagIcon from "./landbranch-assets/estate-tag.svg";
import plazaPinIcon from "./landbranch-assets/plaza-pin.svg";
import roadLanesIcon from "./landbranch-assets/road-lanes.svg";
import userIcon from "./landbranch-assets/user.svg";
import { useReadOnClose } from "../lib/useReadOnClose";
import backIcon from "./landbranch-assets/onBack.png";
import pinIcon from "./landbranch-assets/pin-land.svg";
import offerIcon from "./landbranch-assets/make_offer.svg";
import plazaIcon from "./landbranch-assets/plaza.svg";
import roadIcon from "./landbranch-assets/road.svg";
import districtIcon from "./landbranch-assets/district.svg";
import { sitesShopClient as shopClient } from "@/data/lib/auth/shop-client";
import { invalidateShopQueries } from "@shop/discovery/queryCache";
import { nodeMapImage } from "@web-core/thumbnail";
import "./landbranch.css";
import "./landpdp.css";

export function isLandToken(contractAddress: string | null | undefined, tokenId: string | null | undefined): boolean {
  return !!tokenId && !!contractAddress && !!landCategoryOf(contractAddress);
}

export function jumpInHref(x: number, y: number): string {
  return `/play/?position=${x},${y}`;
}

/** The most parcels the Explorer walls in (its `BOUNDS_MAX_PARCELS`), and the furthest coordinate it takes. */
const BOUNDS_MAX_PARCELS = 4096;
const BOUNDS_MAX_COORD = 32_766;
/** The longest Scene View link offered: well under what servers and CDNs take in a request line. */
const SCENE_HREF_MAX = 4000;

/**
 * A set of parcels as the Explorer's `bounds`: `;`-separated rectangles `x1,y1,x2,y2` (a lone parcel as `x,y`), each
 * row's runs merged with the same run in the rows above it, so an estate of any size that is a rectangle is one entry.
 */
export function boundsParam(parcels: readonly { x: number; y: number }[]): string {
  const rows = new Map<number, Set<number>>();
  for (const { x, y } of parcels) rows.set(y, (rows.get(y) ?? new Set()).add(x));
  type Rect = { x1: number; x2: number; y1: number; y2: number };
  const done: Rect[] = [];
  let open = new Map<string, Rect>();
  for (const y of [...rows.keys()].sort((a, b) => a - b)) {
    const xs = [...rows.get(y)!].sort((a, b) => a - b);
    const next = new Map<string, Rect>();
    for (let i = 0; i < xs.length; ) {
      let j = i;
      while (j + 1 < xs.length && xs[j + 1] === xs[j]! + 1) j++;
      const [x1, x2] = [xs[i]!, xs[j]!];
      const above = open.get(`${x1},${x2}`);
      if (above && above.y2 === y - 1) {
        above.y2 = y;
        next.set(`${x1},${x2}`, above);
        open.delete(`${x1},${x2}`);
      } else next.set(`${x1},${x2}`, { x1, x2, y1: y, y2: y });
      i = j + 1;
    }
    done.push(...open.values());
    open = next;
  }
  done.push(...open.values());
  return done.map((r) => (r.x1 === r.x2 && r.y1 === r.y2 ? `${r.x1},${r.y1}` : `${r.x1},${r.y1},${r.x2},${r.y2}`)).join(";");
}

/** The LAND's north-west parcel, the one its coordinates name: the northernmost row's westernmost parcel. */
export function northWestOf<T extends { x: number; y: number }>(parcels: readonly T[]): T | null {
  return [...parcels].sort((a, b) => b.y - a.y || a.x - b.x)[0] ?? null;
}

/**
 * The web Explorer page Scene View frames: the engine alone (`hud=0`) on the LAND's north-west parcel, the one its
 * coordinates and Jump In name, walled in to its parcels (`bounds`). Always as a guest (`guest=1`), signed in or not: the
 * visitor's own account would join the scene's rooms as them, ending a session they have open elsewhere (a second
 * connection under the same identity), and a page with no HUD has no sign-in screen to fall back on. None for a
 * LAND the Explorer would not wall in (too many parcels, or out of its range) or whose link would be too long: the
 * page then keeps its map rather than offer a view without walls.
 */
export function sceneViewHref(parcels: readonly { x: number; y: number }[]): string | null {
  const first = northWestOf(parcels);
  if (!first) return null;
  const distinct = new Set(parcels.map((p) => `${p.x},${p.y}`));
  if (distinct.size > BOUNDS_MAX_PARCELS) return null;
  if (parcels.some((p) => !Number.isInteger(p.x) || !Number.isInteger(p.y) || Math.abs(p.x) > BOUNDS_MAX_COORD || Math.abs(p.y) > BOUNDS_MAX_COORD)) return null;
  // Written as is, not through URLSearchParams: every value is digits, `-`, `,` and `;`, which a query may hold
  // unencoded, and encoding `,` and `;` (`%2C`, `%3B`) would spend about 40% of the budget on them.
  const href = `/play/?hud=0&position=${first.x},${first.y}&bounds=${boundsParam(parcels)}&guest=1`;
  return href.length > SCENE_HREF_MAX ? null : href;
}

const DESCRIPTION_MAX = 148;
const PARCELS_ONE_ROW = 11;

/**
 * Whether to offer LAND's actions. Anyone may browse a LAND; buying, renting, bidding on and managing it are Ethereum
 * transactions, a web3 wallet's, so an email account (web2) sees none of them, nor does a web3 kind the host only
 * guessed (marketplaceSession). A signed-out visitor keeps them: each starts with signing in.
 */
function useLandActions(): boolean {
  const wallet = useShopWallet();
  return marketplaceSession(wallet.session, wallet.host?.web3Usable !== false).kind !== "web2";
}

export default function LandBranch({ contractAddress: rawContract, tokenId, viewer }: { contractAddress: string; tokenId: string; viewer?: string | null }) {
  const contractAddress = rawContract.toLowerCase();
  const wallet = useShopWallet();
  const account = viewer === undefined ? wallet.account : viewer;
  const nft = useShopQuery(["land-token", contractAddress, tokenId], (signal) => fetchNftResult(contractAddress, tokenId, { client: shopClient(), signal }), { staleMs: 0 });
  const listing = useShopQuery(
    nft.data && !nft.data.order ? ["land-token-order", contractAddress, tokenId, nft.data.nft.owner] : null,
    (signal) =>
      shopClient()
        .market.orders<{ data?: NftResult["order"][] }>({ contractAddress, tokenId, status: "open" }, { signal })
        .then((r) => r.data ?? []),
    { staleMs: 0 },
  );
  const result = useMemo(() => withOpenOrder(nft.data ?? null, listing.data ?? null), [nft.data, listing.data]);
  const tiles = useShopQuery(["atlas-tiles"], (signal) => fetchTiles({ signal }), { staleMs: 5 * 60_000 });
  const category = landCategoryOf(contractAddress)?.category ?? "parcel";
  useSeo({ title: result?.nft.name || (nft.isLoading ? null : category === "estate" ? "Estate" : "Parcel") });

  const backTo = `${SHOP_BASE}/lands?section=${category === "estate" ? "estates" : "parcels"}`;

  if (!result && nft.isLoading) return <LandTokenSkeleton />;
  if (!result) {
    const outage = nft.error ? indexOutage(nft.error) : null;
    return (
      <div className="shop-landtoken" data-testid="land-branch" data-state={nft.isLoading ? "loading" : nft.error ? "error" : "missing"} aria-busy={nft.isLoading || undefined}>
        <BackLink to={backTo} />
        <div className="shop-landtoken__header shop-landtoken__header--empty" />
        {nft.isLoading ? null : (
          <div className="shop-landtoken__container">
            <div className="shop-landtoken__notice" role={nft.error ? "alert" : "status"}>
              <p>{nft.error ? (outage?.message ?? "This LAND could not be loaded.") : "This LAND was not found."}</p>
              {nft.error ? (
                <button type="button" className="shop-landtoken__link" onClick={() => nft.refetch()}>
                  TRY AGAIN
                </button>
              ) : (
                <Link className="shop-landtoken__link" to={backTo}>
                  BROWSE LAND
                </Link>
              )}
            </div>
          </div>
        )}
      </div>
    );
  }
  return (
    <LandTokenView
      result={result}
      tiles={tiles.data?.tiles ?? null}
      account={account ?? null}
      backTo={backTo}
      onSignIn={wallet.host?.onSignIn}
      onChanged={() => {
        nft.refetch();
        listing.refetch();
      }}
    />
  );
}

export function withOpenOrder(result: NftResult | null, orders: readonly (NftResult["order"] | null)[] | null, now: number = Date.now()): NftResult | null {
  if (!result || result.order || !orders?.length) return result;
  const open = orders.find((o) => !!o && o.status === "open" && sameAddress(o.owner, result.nft.owner) && epochMs(o.expiresAt) > now && o.tokenId === result.nft.tokenId);
  return open ? { ...result, order: open } : result;
}

export function BackLink({ to }: { to: string }) {
  return (
    <div className="shop-landtoken__top">
      <Link className="shop-landtoken__back" to={to}>
        <img src={backIcon} alt="" aria-hidden />
        Back
      </Link>
    </div>
  );
}

type ViewProps = { result: NftResult; tiles: Tiles | null; account: string | null; backTo: string; onSignIn?: () => void; onChanged(): void };

function LandTokenView({ result, tiles, account, backTo, onSignIn, onChanged }: ViewProps) {
  const land = landData(result);
  const { nft } = result;
  const parcels = useMemo(() => landParcels(result), [result]);
  const isEstate = land.kind === "estate";
  const dissolved = land.kind === "estate" && land.size === 0;
  const description = land.kind === "parcel" || land.kind === "estate" ? land.description : null;
  // A parcel's own coordinates; an estate's north-west parcel.
  const coordinates = useMemo(() => (land.kind === "parcel" ? { x: land.x, y: land.y } : northWestOf(parcels)), [land, parcels]);
  const sceneHref = useMemo(() => (dissolved ? null : sceneViewHref(parcels)), [dissolved, parcels]);
  const ownEstateId = land.kind === "estate" ? nft.tokenId : land.kind === "parcel" ? (land.estate?.tokenId ?? null) : null;
  const estateId = isEstate ? nft.tokenId : null;
  // The estate as the map draws it, so the Near and Road access rows and the nearby cards describe what it highlights.
  const footprint = useMemo(() => landFootprint(tiles, parcels, estateId), [tiles, parcels, estateId]);
  // While the Rentals contract holds the LAND the page has no proof of whose it is, so it names nobody: the owner
  // row says where it is, and the offers' empty state invites no one.
  const { owner, heldByRentals } = useLandHolder(nft, land);
  const isOwner = !!owner && !!account && sameAddress(owner, account);

  return (
    <div className={`shop-landtoken shop-landpdp${isEstate ? " shop-landtoken--estate" : ""}`} data-testid="land-branch" data-kind={land.kind}>
      <nav className="shop-landpdp__crumbs" aria-label="Breadcrumb">
        <Link to={SHOP_BASE}>Shop</Link>
        <span aria-hidden="true">›</span>
        <Link to={backTo}>Land</Link>
        <span aria-hidden="true">›</span>
        <span aria-current="page">{nft.name}</span>
      </nav>
      <div className="shop-landpdp__hero">
        <LandPreview
          tiles={tiles}
          parcels={parcels}
          estateId={estateId}
          chainId={nft.chainId}
          name={nft.name}
          coordinates={dissolved ? null : coordinates}
          jumpInHref={coordinates && !dissolved ? jumpInHref(coordinates.x, coordinates.y) : null}
          sceneHref={sceneHref}
          dissolved={dissolved}
        />
        <div className="shop-landpdp__info">
          <div className="shop-landpdp__title-row">
            <h1 className="shop-landtoken__title shop-landpdp__title">{nft.name}</h1>
            <ShareButton name={nft.name} />
          </div>
          <div className="shop-landpdp__tags">
            <Tag variant="item" icon={<img src={estateTagIcon} alt="" />} data-testid="land-kind-tag">
              {land.kind === "estate" ? `Estate · ${land.size.toLocaleString("en-US")} ${land.size === 1 ? "parcel" : "parcels"}` : "Parcel"}
            </Tag>
            <Tag variant="item" icon={<GeneralEthereum />}>
              {nft.network === "MATIC" ? "Polygon" : "Ethereum"}
            </Tag>
          </div>
          {description?.trim() ? <Description text={description} /> : null}
          <LandAttributes result={result} land={land} owner={owner} heldByRentals={heldByRentals} tiles={tiles} footprint={footprint} coordinates={coordinates} />
          <hr className="shop-landpdp__divider" />
          <div className="shop-landtoken__action-box">
            <SaleRentBox result={result} land={land} account={account} onSignIn={onSignIn} onChanged={onChanged} />
          </div>
          <p className="shop-landpdp__note">
            <GeneralInfoButton size={16} aria-hidden="true" />
            LAND can only be purchased with MANA on Ethereum.
          </p>
        </div>
      </div>
      <LandNearby tiles={tiles} parcels={footprint} ownEstateId={ownEstateId} chainId={nft.chainId} />
      <LandUses />
      {land.kind === "estate" && land.size > 0 ? <ParcelCoordinates parcels={land.parcels} total={land.size} /> : null}
      <LandActivity contractAddress={nft.contractAddress} tokenId={nft.tokenId} account={account} owner={isOwner ? "you" : heldByRentals ? "unknown" : "someone-else"} partOfEstate={partOfEstateOf(land)} />
      <TransactionHistory contractAddress={nft.contractAddress} tokenId={nft.tokenId} />
    </div>
  );
}

/**
 * Who holds the LAND, as the owner row names it. A parcel inside an estate is held by the Estate registry, so its
 * holder is the estate's: that NFT is read on its own, and named only once it answers and still lists the parcel
 * among its members. A registry-held parcel that names no estate, or whose estate no longer lists it, names nobody:
 * the two reads disagree, and the page has no proof of whose it is. While the Rentals contract holds the LAND, or its
 * estate, it names nobody either.
 */
function useLandHolder(nft: NftResult["nft"], land: LandNftData): { owner: string | null; heldByRentals: boolean } {
  const registry = estateContract(nft.chainId);
  const inRegistry = land.kind === "parcel" && sameAddress(nft.owner, registry);
  const estateId = inRegistry && land.kind === "parcel" && land.estate ? land.estate.tokenId : null;
  const estate = useShopQuery(estateId ? ["land-parcel-estate", registry, estateId] : null, (signal) => fetchNftResult(registry, estateId!, { client: shopClient(), signal }));
  let holder: NftResult["nft"] | null = nft;
  if (inRegistry) {
    const read = estate.data ? landData(estate.data) : null;
    const lists = land.kind === "parcel" && read?.kind === "estate" && read.parcels.some((p) => p.x === land.x && p.y === land.y);
    holder = estateId && lists ? (estate.data?.nft ?? null) : null;
  }
  if (!holder) return { owner: null, heldByRentals: false };
  const heldByRentals = isHeldByRentals(holder);
  return { owner: heldByRentals ? null : holder.owner || null, heldByRentals };
}

/** Figma land-info's share button: the system share sheet where there is one, else (or when it refuses) the link copied. */
function ShareButton({ name }: { name: string }) {
  const url = typeof window === "undefined" ? "" : window.location.href;
  const share = (copy: () => void) => {
    if (typeof navigator.share !== "function") return copy();
    // closing the sheet (AbortError) is the visitor's answer; any other refusal falls back to the copy
    navigator.share({ title: name, url }).catch((error: unknown) => {
      if ((error as { name?: string } | null)?.name !== "AbortError") copy();
    });
  };
  return (
    <CopyFeedback value={url} copiedLabel="Link copied" successAnnouncement="Link copied" errorAnnouncement="Could not copy the link">
      {(copy) => (
        <Button variant="text" iconOnly round={34} iconSize={20} aria-label={`Share ${name}`} title="Share" onClick={() => share(copy)}>
          <MenusShare aria-hidden="true" />
        </Button>
      )}
    </CopyFeedback>
  );
}

/** Figma land-attribute rows: owner, coordinates, the estate a parcel belongs to, the nearest plaza and road access. */
function LandAttributes({
  result,
  land,
  owner,
  heldByRentals,
  tiles,
  footprint,
  coordinates,
}: {
  result: NftResult;
  land: LandNftData;
  owner: string | null;
  heldByRentals: boolean;
  tiles: Tiles | null;
  footprint: readonly { x: number; y: number }[];
  coordinates: { x: number; y: number } | null;
}) {
  const { nft } = result;
  const plaza = useMemo(() => (tiles && footprint.length ? nearestPlaza(tiles, footprint) : null), [tiles, footprint]);
  const road = useMemo(() => (tiles && footprint.length ? roadAccessText(roadSides(tiles, footprint)) : null), [tiles, footprint]);
  return (
    <dl className="shop-landpdp__attributes" data-testid="land-attributes">
      {owner || heldByRentals ? (
        <div className="shop-landpdp__attribute">
          <dt>
            <img src={userIcon} alt="" width={16} height={16} />
            Owner
          </dt>
          <dd>
            {owner ? (
              <Link className="shop-landpdp__owner" to={`${SHOP_BASE}/accounts/${owner}`} title={owner}>
                <Avatar address={owner} size={24} />
                <ProfileName address={owner} />
              </Link>
            ) : (
              "In the Rentals contract"
            )}
          </dd>
        </div>
      ) : null}
      {coordinates ? (
        <div className="shop-landpdp__attribute">
          <dt>
            <GeneralMapPin size={16} aria-hidden="true" />
            Coordinates
          </dt>
          <dd>{`${coordinates.x}, ${coordinates.y}`}</dd>
        </div>
      ) : null}
      {land.kind === "parcel" && land.estate ? (
        <div className="shop-landpdp__attribute">
          <dt>
            <img src={estateTagIcon} alt="" width={16} height={16} />
            Estate
          </dt>
          <dd>
            <Link className="shop-landpdp__link" to={`${SHOP_BASE}/token/${estateContract(nft.chainId)}/${land.estate.tokenId}`}>
              {land.estate.name || "Estate"}
            </Link>
          </dd>
        </div>
      ) : null}
      {plaza ? (
        <div className="shop-landpdp__attribute">
          <dt>
            <img src={plazaPinIcon} alt="" width={16} height={16} />
            Near
          </dt>
          <dd>{nearText(plaza)}</dd>
        </div>
      ) : null}
      {road ? (
        <div className="shop-landpdp__attribute">
          <dt>
            <img src={roadLanesIcon} alt="" width={16} height={16} />
            Road access
          </dt>
          <dd>{road}</dd>
        </div>
      ) : null}
    </dl>
  );
}

/** Figma pdp-activity on the LAND page: the open offers, and the LAND's rentals. */
function LandActivity({
  contractAddress,
  tokenId,
  account,
  owner,
  partOfEstate,
}: {
  contractAddress: string;
  tokenId: string;
  account: string | null;
  /** Whose LAND it is to the visitor, as the owner row reads it: unknown while the Rentals contract holds it. */
  owner: "you" | "someone-else" | "unknown";
  partOfEstate: boolean;
}) {
  const [tab, setTab] = useState<"offers" | "rentals">("offers");
  const params = { contractAddress, tokenId };
  const invite = useLandActions() && !partOfEstate && owner === "someone-else";
  const offersLine = partOfEstate
    ? "This parcel is part of an Estate and can't receive offers on its own."
    : owner === "you"
      ? "Offers made for your LAND will show here."
      : owner === "unknown"
        ? HELD_OFFERS_LINE
        : "Be the first one to make an offer for this LAND.";
  return (
    <section className="shop-landpdp__activity" aria-label="Activity" data-testid="land-activity">
      <TabsBar label="Activity" variant="compact" className="shop-landpdp__activity-tabs">
        <Tabs variant="compact" label="Offers" id="land-activity-offers" aria-controls="land-activity-panel" selected={tab === "offers"} onClick={() => setTab("offers")} />
        <Tabs variant="compact" label="Rentals" id="land-activity-rentals" aria-controls="land-activity-panel" selected={tab === "rentals"} onClick={() => setTab("rentals")} />
      </TabsBar>
      <div className="shop-landpdp__activity-panel" role="tabpanel" id="land-activity-panel" aria-labelledby={`land-activity-${tab}`}>
        {tab === "offers" ? (
          <BidList
            contractAddress={contractAddress}
            tokenId={tokenId}
            account={account}
            locked={owner === "unknown" || partOfEstate}
            empty={
              <ActivityEmpty
                icon={<ShopOffer size={32} aria-hidden="true" />}
                title="There are no offers yet"
                subtitle={offersLine}
                action={!invite ? null : <SpaButtonLink to={shopPath("tokenBid", params)}>Make an offer</SpaButtonLink>}
              />
            }
            failed={(retry) => <ActivityFailed what="offers" onRetry={retry} />}
          />
        ) : (
          <RentalHistory
            contractAddress={contractAddress}
            tokenId={tokenId}
            empty={<ActivityEmpty icon={<GeneralCalendar size={32} aria-hidden="true" />} title="No rentals yet" subtitle="This LAND has no public rentals on record." action={null} />}
            failed={(retry) => <ActivityFailed what="rentals" onRetry={retry} />}
          />
        )}
      </div>
    </section>
  );
}

/** Why a LAND the Rentals contract holds takes no offers, in the sale box and the activity alike. */
const HELD_OFFERS_LINE = "Offers open again once this LAND is back from its rental.";

/** A parcel inside an estate takes no offers or rentals on its own. */
function partOfEstateOf(land: LandNftData): boolean {
  return land.kind === "parcel" && !!land.estate;
}

/** A list that could not be read: said so, with another try, never shown as an empty history. */
function ActivityFailed({ what, onRetry }: { what: string; onRetry(): void }) {
  return <EmptyState appearance="shop" variant="inline" tone="error" role="alert" title={`The ${what} could not be loaded`} actions={[{ label: "Try again", onClick: onRetry, variant: "outline" }]} />;
}

/** Figma empty-state inside pdp-activity: the icon in its wash, a title, a line and an action. */
function ActivityEmpty({ icon, title, subtitle, action }: { icon: ReactNode; title: string; subtitle: string; action: ReactNode }) {
  return <EmptyState appearance="shop" variant="inline" icon={icon} iconWash title={title} subtitle={subtitle} actions={action ?? undefined} />;
}

/** The design system's button as a link, followed in the app (a modified or middle click opens it as a link does). */
function SpaButtonLink({ to, children }: { to: string; children: string }) {
  const navigate = useNavigate();
  return (
    <Button
      size="md"
      variant="secondary"
      href={to}
      onClick={(event: MouseEvent<HTMLAnchorElement>) => {
        if (event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
        event.preventDefault();
        navigate(to);
      }}
    >
      {children}
    </Button>
  );
}

function Coordinate({ x, y }: { x: number; y: number }) {
  return (
    <span className="shop-landtoken__badge">
      <img className="shop-landtoken__pin" src={pinIcon} alt="" aria-hidden />
      {`${x},${y}`}
    </span>
  );
}

function Description({ text }: { text: string | null }) {
  const [more, setMore] = useState(false);
  const long = !!text && text.length > DESCRIPTION_MAX;
  return (
    <div className="shop-landtoken__description">
      <h2 className="shop-landtoken__subheader">Description</h2>
      <div className="shop-landtoken__description-text">{text ? (long && !more ? `${text.substring(0, DESCRIPTION_MAX)}...` : text) : "No description"}</div>
      {long ? (
        <button type="button" className="shop-landtoken__link" onClick={() => setMore((m) => !m)} aria-expanded={more}>
          {more ? "READ LESS" : "READ MORE"}
        </button>
      ) : null}
    </div>
  );
}

function Avatar({ address, size }: { address: string; size: number }) {
  const profile = useProfile(address);
  return profile?.picture ? (
    <img className="shop-landtoken__avatar" src={profile.picture} alt="" width={size} height={size} />
  ) : (
    <span className="shop-landtoken__avatar shop-landtoken__avatar--blank" style={{ width: size, height: size }} aria-hidden />
  );
}

function ProfileName({ address }: { address: string }) {
  const profile = useProfile(address);
  return <>{profile?.name || shortAddress(address)}</>;
}

const HIGHLIGHT: { kind: keyof Proximity; name: string; icon: string }[] = [
  { kind: "plaza", name: "Plaza", icon: plazaIcon },
  { kind: "road", name: "Road", icon: roadIcon },
  { kind: "district", name: "District", icon: districtIcon },
];

export function LandTokenHighlights({ result, tiles }: { result: NftResult; tiles: Tiles | null }) {
  const proximity = useMemo<Proximity | undefined>(() => {
    if (!tiles) return undefined;
    const land = landData(result);
    const index = proximityIndex(tiles);
    if (land.kind === "parcel") return parcelProximity({ x: land.x, y: land.y }, index, tiles[`${land.x},${land.y}`]);
    if (land.kind === "estate") return estateProximity(land.parcels, index);
    return undefined;
  }, [tiles, result]);
  return proximity ? <Highlights proximity={proximity} /> : null;
}

export function LandTokenDetails({ result }: { result: NftResult }) {
  return <DetailsBox result={result} land={landData(result)} rental={result.rental} order={result.order} />;
}

export function LandTokenMap({ result, tiles }: { result: NftResult; tiles: Tiles | null }) {
  const parcels = useMemo(() => landParcels(result), [result]);
  const land = landData(result);
  return (
    <div className="shop-landtoken__header">
      {tiles ? (
        <LandAtlas
          className="shop-landtoken__map"
          tiles={tiles}
          selection={parcels}
          estateId={land.kind === "estate" ? result.nft.tokenId : null}
          chainId={result.nft.chainId}
          label={`Map of ${result.nft.name}`}
        />
      ) : null}
    </div>
  );
}

function Highlights({ proximity }: { proximity: Proximity }) {
  const shown = HIGHLIGHT.filter((h) => proximity[h.kind] !== undefined);
  if (!shown.length) return null;
  return (
    <div className="shop-landtoken__highlights" data-testid="land-highlights">
      <h2 className="shop-landtoken__subheader">Highlights</h2>
      <div className="shop-landtoken__highlight-row">
        {shown.map((h) => (
          <div key={h.kind} className="shop-landtoken__highlight" data-kind={h.kind}>
            <span className="shop-landtoken__highlight-icon">
              <img src={h.icon} alt="" aria-hidden />
            </span>
            <span className="shop-landtoken__highlight-text">
              <span className="shop-landtoken__highlight-name">{h.name}</span>
              <span className="shop-landtoken__highlight-desc">{distanceText(proximity[h.kind]!)}</span>
            </span>
          </div>
        ))}
      </div>
    </div>
  );
}

function FiatPrice({ wei, suffix }: { wei: string; suffix?: string }) {
  return useContext(QueryClientContext) ? <FiatPriceRead wei={wei} suffix={suffix} /> : null;
}

function FiatPriceRead({ wei, suffix }: { wei: string; suffix?: string }) {
  const rate = useManaRate();
  if (!rate.data) return null;
  let cents: number;
  try {
    cents = manaWeiToUsdCents(wei, rate.data);
  } catch {
    return null;
  }
  if (!Number.isFinite(cents)) return null;
  return (
    <span className="shop-landtoken__fiat">
      ({(cents / 100).toLocaleString("en-US", { style: "currency", currency: "USD" })}
      {suffix ?? ""})
    </span>
  );
}

type SaleRentBoxProps = { result: NftResult; land: LandNftData; account: string | null; onSignIn?: () => void; onChanged(): void };

function SaleRentBox({ result, land, account, onSignIn, onChanged }: SaleRentBoxProps) {
  const web3 = useLandActions();
  const { nft, order, rental } = result;
  const asset = { chainId: nft.chainId, contractAddress: nft.contractAddress, tokenId: nft.tokenId, owner: nft.owner };
  // The LAND as its buy dialog shows it: its name, its map picture (from the node, as its card draws it) and whether it
  // is a parcel or an Estate.
  const landDisplay = { name: nft.name ?? "", thumbnail: nodeMapImage(nft.image), category: nft.category ?? undefined };
  const rentalOpen = isRentalOpen(rental);
  const isOwner = isOwnedBy(asset, account, rental);
  // Offers are locked while the Rentals contract holds the LAND (rented, or waiting to be claimed back): the activity's
  // empty state says the same.
  const offersLocked = partOfEstateOf(land) || isHeldByRentals(asset);
  const lockedReason = partOfEstateOf(land) ? "This parcel is part of an Estate and can't receive offers on its own." : HELD_OFFERS_LINE;
  const lockedReasonId = useId();
  const isTenant = !!rental?.tenant && !!account && sameAddress(rental.tenant, account);
  const brokenListing = isEstateListingAffectedByUpgrade(land.kind === "estate" ? land.size : 0, order?.createdAt);
  const maxPrice = rental ? maxPriceOfPeriods(rental) : null;
  const [view, setView] = useState<"sale" | "rent">(!!order || !rentalOpen ? "sale" : "rent");
  // The order the buyer opened Buy on: its network, LAND, listing and price. The dialog it opened buys only that one; when
  // the page shows another (a replaced trade, a new price), the dialog is told (`changed`) and its token is revoked.
  const [buyingFor, setBuyingFor] = useState<string | null>(null);
  const buying = buyingFor !== null;
  // A sale that went out (confirmed, or still confirming) has this LAND and its order read again once its dialog
  // closes, or this box unmounts, not while it shows (refetch drops the token and would take the dialog with it).
  const { arm: readAgainOnClose, fire: readIfBought } = useReadOnClose(onChanged);
  const closeBuy = () => {
    setBuyingFor(null);
    readIfBought();
  };
  const [period, setPeriod] = useState<number | null>(null);
  const partOfEstate = partOfEstateOf(land);
  const executed = isRentalExecuted(rental);
  const endDate = executed && rental ? rentalEndDate(rental) : null;
  const ended = executed && rental ? hasRentalEnded(rental) : false;
  const params = { contractAddress: nft.contractAddress, tokenId: nft.tokenId };
  const assetType = land.kind === "estate" ? "estate" : "parcel";
  const priceWei = order ? parseManaWei(order.price) : null;
  const buyable = !!order && !!priceWei && !brokenListing;
  const orderReviewKey = order ? [nft.chainId, nft.contractAddress.toLowerCase(), nft.tokenId, order.tradeId ?? "", order.id, order.price].join("|") : null;
  const buyChanged = buying && buyingFor !== orderReviewKey;

  return (
    <div className="shop-landtoken__sale" data-testid="land-sale-box">
      {order ? <EstateUpgradeWarning result={result} listingCreatedAt={order.createdAt} isOwnListing={isOwner} /> : null}
      {rentalOpen && maxPrice ? (
        <div className="shop-landtoken__views" role="tablist">
          <button type="button" role="tab" aria-selected={view === "sale"} disabled={view === "sale"} className="shop-landtoken__view" onClick={() => setView("sale")}>
            Sale
          </button>
          <button type="button" role="tab" aria-selected={view === "rent"} disabled={view === "rent"} className="shop-landtoken__view" onClick={() => setView("rent")}>
            Rent
          </button>
        </div>
      ) : null}
      <div className="shop-landtoken__actions">
        {view === "rent" && rentalOpen && maxPrice ? (
          <>
            <div className="shop-landtoken__price">
              <div className="shop-landtoken__price-title">Price</div>
              <div className="shop-landtoken__price-value">
                <ShopManaMark size={18} network="ethereum" />
                <span className="shop-landtoken__price-mana">{manaText(maxPrice)}</span>
                <ManaName network="ethereum" />
                <span className="shop-landtoken__per-day">/day</span>
                <FiatPrice wei={maxPrice} suffix="/day" />
              </div>
            </div>
            {rental ? <PeriodPicker periods={rental.periods} value={period} onChange={setPeriod} /> : null}
            {!isOwner && web3 ? (
              <Link
                className="shop-landtoken__primary"
                to={`${shopPath("tokenRent", params)}${period !== null ? `?period=${period}` : ""}`}
                data-testid="land-rent"
                aria-disabled={partOfEstate || period === null || undefined}
                title={partOfEstate ? "This parcel is part of an Estate and can't be rented on its own." : undefined}
                onClick={partOfEstate || period === null ? (e) => e.preventDefault() : undefined}
              >
                Rent
              </Link>
            ) : null}
          </>
        ) : (
          <>
            {order && priceWei ? (
              <div className="shop-landtoken__price">
                <div className="shop-landtoken__price-title">Price</div>
                <div className="shop-landtoken__price-value" data-testid="land-price">
                  <ShopManaMark size={18} network={order.network === "MATIC" ? "polygon" : "ethereum"} />
                  <span className="shop-landtoken__price-mana">{manaText(order.price)}</span>
                  <ManaName network={order.network === "MATIC" ? "polygon" : "ethereum"} />
                  <FiatPrice wei={order.price} />
                </div>
              </div>
            ) : isOwner && rental?.tenant && endDate && !ended ? (
              <div className="shop-landtoken__upper">
                This {assetType} is rented by {shortAddress(rental.tenant)} until <strong>{dateText(endDate.getTime())}</strong>.
              </div>
            ) : isTenant && endDate && !ended ? (
              <div className="shop-landtoken__upper">
                You are renting this {assetType} until <strong>{dateText(endDate.getTime())}</strong>.
              </div>
            ) : (isTenant || isOwner) && endDate && ended ? (
              <div className="shop-landtoken__upper">
                The rent of this {assetType} ended on <strong>{dateText(endDate.getTime())}</strong>.
              </div>
            ) : (
              <div className="shop-landtoken__upper" data-testid="land-not-for-sale">
                Currently not listed for sale
              </div>
            )}
            {isOwner && rental && account && canBeClaimed(account, rental, asset) ? (
              <div className="shop-landtoken__upper-desc">You can claim this {assetType} back from the manage page.</div>
            ) : null}
            {!isOwner ? (
              <>
                {isTenant && !ended ? (
                  <a className="shop-landtoken__primary shop-landtoken__primary--builder" href="/download/creator-hub">
                    Manage in Creator Hub
                  </a>
                ) : null}
                <div className="shop-landtoken__sale-buttons">
                  {buyable && web3 ? (
                    <button type="button" className="shop-landtoken__primary" onClick={() => (account ? setBuyingFor(orderReviewKey) : onSignIn?.())} data-testid="land-buy">
                      <ShopManaMark size={16} network="ethereum" />
                      <span>Buy with MANA</span>
                    </button>
                  ) : null}
                  {!web3 ? null : offersLocked ? (
                    // A button that does nothing, so no menu or new tab reaches the bid page, yet it takes the focus and
                    // its reason is read with it.
                    <>
                      <button type="button" className="shop-landtoken__bid" aria-disabled="true" aria-describedby={lockedReasonId} data-testid="make-offer" title={lockedReason}>
                        <img src={offerIcon} alt="" aria-hidden />
                        Make an offer
                      </button>
                      {/* hidden: read once, as the button's description, not again in the reading order */}
                      <span id={lockedReasonId} hidden>
                        {lockedReason}
                      </span>
                    </>
                  ) : (
                    <Link className="shop-landtoken__bid" to={shopPath("tokenBid", params)} data-testid="make-offer">
                      <img src={offerIcon} alt="" aria-hidden />
                      Make an offer
                    </Link>
                  )}
                </div>
              </>
            ) : null}
          </>
        )}
        {isOwner && web3 ? (
          <Link className="shop-landtoken__manage" to={shopPath("tokenManage", params)} data-testid="land-manage">
            Manage
          </Link>
        ) : null}
      </div>
      {executed && endDate && !ended && !isTenant && !isOwner ? (
        <div className="shop-landtoken__message">
          This LAND is rented until <span className="shop-landtoken__rented-until">{dateText(endDate.getTime())}</span>
        </div>
      ) : null}
      {buying && order && priceWei && order.tradeId ? (
        <LandTradeBuy
          name={nft.name}
          display={landDisplay}
          tradeId={order.tradeId}
          quoted={priceWei as ManaWei}
          land={{ contractAddress: nft.contractAddress.toLowerCase(), tokenId: nft.tokenId }}
          changed={buyChanged}
          onClose={closeBuy}
          onDone={readAgainOnClose}
          onPending={readAgainOnClose}
        />
      ) : null}
      {buying && order && priceWei && !order.tradeId ? (
        <LegacyOrderBuy
          name={nft.name}
          display={landDisplay}
          contractAddress={nft.contractAddress}
          tokenId={nft.tokenId}
          order={{ id: order.id, marketplaceAddress: order.marketplaceAddress, price: order.price, chainId: order.chainId }}
          quoted={priceWei as ManaWei}
          changed={buyChanged}
          onClose={closeBuy}
          onDone={readAgainOnClose}
          onPending={readAgainOnClose}
        />
      ) : null}
    </div>
  );
}

function Info({ title, children }: { title: string; children: ReactNode }) {
  return (
    <div className="shop-landtoken__row">
      <div className="shop-landtoken__row-title">{title}</div>
      <div className="shop-landtoken__row-content">{children}</div>
    </div>
  );
}

function estateContract(chainId: number): string {
  try {
    return landNetwork(chainId).estate;
  } catch {
    return landNetwork(landChainId()).estate;
  }
}

function DetailsBox({ result, land, rental, order }: { result: NftResult; land: LandNftData; rental: RentalListing | null; order: NftResult["order"] }) {
  const { nft } = result;
  const activeRental = !!rental && (rental.status === "open" || rental.status === "executed");
  // the lessor of a rental under way, else whoever the page's owner row names: a parcel inside an estate names the
  // estate's owner, never the Estate registry, and a LAND or estate the Rentals contract holds names nobody
  const holder = useLandHolder(nft, land);
  const owner = activeRental && rental?.lessor ? rental.lessor : holder.owner;
  return (
    <div className="shop-landtoken__box" data-testid="land-details">
      <div className="shop-landtoken__box-header">Item details</div>
      <div className="shop-landtoken__box-content">
        <Info title="Type">
          {land.kind === "estate" ? (
            `Estate (${land.size})`
          ) : land.kind === "parcel" && land.estate ? (
            <>
              Parcel (part of <Link to={`${SHOP_BASE}/token/${estateContract(nft.chainId)}/${land.estate.tokenId}`}>{land.estate.name || "Estate"}</Link>)
            </>
          ) : (
            "Parcel"
          )}
        </Info>
        <Info title="Network">{nft.network}</Info>
        {order ? <Info title="Order expiration">{relativeTime(epochMs(order.expiresAt))}</Info> : null}
        {rental ? <Info title="Rental expiration">{relativeTime(epochMs(rental.expiration))}</Info> : null}
        {owner ? (
          <Info title="Owner">
            <Link className="shop-landtoken__inline-profile" to={`${SHOP_BASE}/accounts/${owner}`} title={owner}>
              <Avatar address={owner} size={20} />
              <ProfileName address={owner} />
            </Link>
          </Info>
        ) : null}
      </div>
    </div>
  );
}

function ParcelCoordinates({ parcels: unsorted, total }: { parcels: { x: number; y: number }[]; total: number }) {
  const [open, setOpen] = useState(false);
  const parcels = useMemo(() => [...unsorted].sort((a, b) => a.y - b.y || a.x - b.x), [unsorted]);
  const landContract = useMemo(() => landNetwork(landChainId()).land, []);
  return (
    <div className="shop-landtoken__parcels" data-testid="land-parcels">
      <h2 className="shop-landtoken__subheader">Parcels</h2>
      <div className={`shop-landtoken__coordinates${open ? "" : " shop-landtoken__coordinates--collapsed"}`}>
        {parcels.map((p) => (
          <Link key={`${p.x},${p.y}`} to={`${SHOP_BASE}/token/${landContract}/${landTokenId(p.x, p.y)}`}>
            <Coordinate x={p.x} y={p.y} />
          </Link>
        ))}
        {parcels.length < total ? (
          <span className="shop-landtoken__more-text">
            and <strong>{total - parcels.length}</strong> more
          </span>
        ) : null}
      </div>
      {parcels.length > PARCELS_ONE_ROW ? (
        <div className="shop-landtoken__show-more">
          <button type="button" className="shop-landtoken__link" onClick={() => setOpen((o) => !o)} aria-expanded={open}>
            {open ? "SHOW LESS" : "SHOW MORE"}
          </button>
        </div>
      ) : null}
    </div>
  );
}

const SHORT_DAY = new Intl.DateTimeFormat("en-US", { month: "short", day: "2-digit" });

function PeriodPicker({ periods, value, onChange }: { periods: RentalListing["periods"]; value: number | null; onChange(i: number | null): void }) {
  const start = Date.now();
  return (
    <>
      <div className="shop-landtoken__period-title">Period</div>
      <select
        className="shop-landtoken__period"
        value={value ?? ""}
        onChange={(e) => onChange(e.target.value === "" ? null : Number(e.target.value))}
        aria-label="Select period"
        data-testid="land-rent-period"
      >
        <option value="" disabled>
          Select period
        </option>
        {periods.map((p, i) => {
          const total = (BigInt(p.pricePerDay) * BigInt(p.maxDays)).toString();
          const until = `${SHORT_DAY.format(new Date(start))} - ${SHORT_DAY.format(new Date(start + p.maxDays * 86_400_000))}`;
          return (
            <option key={i} value={i}>
              {`${p.maxDays} days (${until}) · ${manaText(total)} MANA`}
            </option>
          );
        })}
      </select>
    </>
  );
}

function LinkedProfile({ address }: { address: string }) {
  return (
    <Link className="shop-landtoken__inline-profile" to={`${SHOP_BASE}/accounts/${address}`} title={address}>
      <Avatar address={address} size={24} />
      <ProfileName address={address} />
    </Link>
  );
}

function InlineMana({ wei, network }: { wei: string; network?: string }) {
  const chain = network === "MATIC" || network === "polygon" ? "polygon" : "ethereum";
  return (
    <span className="shop-landtoken__inline-mana">
      <ShopManaMark size={14} network={chain} />
      {manaText(wei)}
      <ManaName network={chain} />
    </span>
  );
}

const WEEK_MS = 7 * 86_400_000;
const LONG_DAY = new Intl.DateTimeFormat("en-US", { month: "long", day: "numeric", year: "numeric" });

function pppText(ms: number): string {
  const parts = LONG_DAY.formatToParts(new Date(ms));
  const day = Number(parts.find((p) => p.type === "day")?.value ?? 0);
  const month = parts.find((p) => p.type === "month")?.value ?? "";
  const year = parts.find((p) => p.type === "year")?.value ?? "";
  const ord = day % 100 >= 11 && day % 100 <= 13 ? "th" : (["th", "st", "nd", "rd"][day % 10] ?? "th");
  return `${month} ${day}${ord}, ${year}`;
}

function eventDate(ms: number): string {
  return Date.now() - ms > WEEK_MS ? pppText(ms) : relativeTime(ms);
}

type Column = { title: string; wide?: boolean };

function HistoryTable({ title, columns, rows, page, total, perPage, onPage, testId }: { title: string; columns: Column[]; rows: ReactNode[][]; page: number; total: number; perPage: number; onPage(p: number): void; testId: string }) {
  const pages = Math.max(1, Math.ceil(total / perPage));
  return (
    <div className="shop-landtoken__table" data-testid={testId}>
      <div className="shop-landtoken__table-tabs">
        <div className="shop-landtoken__table-title">{title}</div>
      </div>
      <table className="shop-landtoken__table-grid">
        <tbody>
          <tr>
            {columns.map((c) => (
              <th key={c.title} scope="col" data-wide={c.wide || undefined}>
                <span>{c.title}</span>
              </th>
            ))}
          </tr>
          {rows.map((cells, r) => (
            <tr key={r}>
              {cells.map((cell, i) => (
                <td key={columns[i]!.title} data-wide={columns[i]!.wide || undefined} style={{ width: `${100 / columns.length}%` }}>
                  {cell}
                </td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
      {pages > 1 ? (
        <div className="shop-landtoken__pagination">
          <span>{`Showing ${(page - 1) * perPage + 1}-${Math.min(page * perPage, total)}  of ${total}`}</span>
          <nav className="shop-landtoken__pages" aria-label={`${title} pages`}>
            {Array.from({ length: pages }, (_, i) => i + 1)
              .filter((p) => p === 1 || p === pages || Math.abs(p - page) <= 1)
              .map((p, i, shown) => (
                <span key={p}>
                  {i > 0 && p - shown[i - 1]! > 1 ? <span className="shop-landtoken__page-gap">…</span> : null}
                  <button type="button" className="shop-landtoken__page" aria-current={p === page ? "page" : undefined} onClick={() => onPage(p)}>
                    {p}
                  </button>
                </span>
              ))}
          </nav>
        </div>
      ) : null}
    </div>
  );
}

const SALES_PER_PAGE = 5;
const SALE_TYPE: Record<string, string> = { order: "Listing", bid: "Bid", mint: "Mint" };

/** The cache prefix of every page of one history: its query key without the page. */
const historyPrefix = (key: readonly unknown[]) => `${JSON.stringify(key).slice(0, -1)},`;

/**
 * A later page of a history that came back empty (its total shrank under it, to nothing perhaps): every cached page
 * of that history is dropped, so no later mount reads the old total either, and the table goes back to the last page
 * that holds rows (the first, if none does), read afresh. Only the current page's own answer counts, never the previous
 * page's that `keepPrevious` shows meanwhile.
 */
function useStayInRange(read: { data: unknown; isPlaceholder?: boolean }, rows: number, total: number, page: number, perPage: number, history: readonly unknown[], setPage: (page: number) => void) {
  const answered = read.data !== undefined && !read.isPlaceholder;
  const last = Math.max(1, Math.ceil(total / perPage));
  const prefix = historyPrefix(history);
  useEffect(() => {
    if (!answered || rows > 0 || last >= page) return;
    setPage(last);
    invalidateShopQueries(prefix);
  }, [answered, rows, total, last, page, prefix, setPage]);
}

/** The page the rows on screen belong to: while `keepPrevious` shows the previous page's rows, that page, not the one asked for. */
function useShownPage(read: { data: unknown; isPlaceholder?: boolean }, page: number): number {
  const shown = useRef(page);
  if (read.data !== undefined && !read.isPlaceholder) shown.current = page;
  return shown.current;
}

function TransactionHistory({ contractAddress, tokenId }: { contractAddress: string; tokenId: string }) {
  const [page, setPage] = useState(1);
  const sales = useShopQuery(
    ["land-sales", contractAddress, tokenId, page],
    (signal) => shopClient().market.sales<{ data?: Sale[]; total?: number }>({ contractAddress, tokenId, first: SALES_PER_PAGE, skip: (page - 1) * SALES_PER_PAGE }, { signal }),
    { keepPrevious: true },
  );
  const rows = sales.data?.data ?? [];
  const total = sales.data?.total ?? 0;
  useStayInRange(sales, rows.length, total, page, SALES_PER_PAGE, ["land-sales", contractAddress, tokenId], setPage);
  const shownPage = useShownPage(sales, page);
  // Figma's pdp-sales-table stands under the activity for every LAND: once read, a history with no sales at all says so.
  if (!rows.length) {
    if (!sales.error && (!sales.data || total > 0)) return null;
    return (
      <div className="shop-landtoken__history">
        <div className="shop-landtoken__table" data-testid="land-sales">
          <div className="shop-landtoken__table-tabs">
            <div className="shop-landtoken__table-title">Latest Sales</div>
          </div>
          {sales.error ? (
            <ActivityFailed what="sales" onRetry={sales.refetch} />
          ) : (
            <ActivityEmpty icon={<ShopManaMark size={32} network="ethereum" tip={false} />} title="No sales yet" subtitle="This LAND's sales will show here." action={null} />
          )}
        </div>
      </div>
    );
  }
  return (
    <div className="shop-landtoken__history">
      <HistoryTable
        title="Latest Sales"
        testId="land-sales"
        columns={[{ title: "From", wide: true }, { title: "To", wide: true }, { title: "Type" }, { title: "When" }, { title: "Price" }]}
        rows={rows.map((sale) => [
          <LinkedProfile key="from" address={sale.seller} />,
          <LinkedProfile key="to" address={sale.buyer} />,
          SALE_TYPE[sale.type] ?? sale.type,
          eventDate(epochMs(sale.timestamp)),
          <InlineMana key="price" wei={sale.price} network={sale.network} />,
        ])}
        page={shownPage}
        total={sales.data?.total ?? rows.length}
        perPage={SALES_PER_PAGE}
        onPage={setPage}
      />
    </div>
  );
}

// Five rows, as Figma's tables hold, so a page fits the activity's fixed height.
const RENTALS_PER_PAGE = 5;

function RentalHistory({
  contractAddress,
  tokenId,
  empty = null,
  failed,
}: {
  contractAddress: string;
  tokenId: string;
  /** Shown once a read answers with no rentals. */
  empty?: ReactNode;
  /** Shown when the read fails, given another try. */
  failed?: (retry: () => void) => ReactNode;
}) {
  const [page, setPage] = useState(1);
  const history = useShopQuery(
    ["land-rental-history", contractAddress, tokenId, page],
    (signal) =>
      fetchRentalListings(
        // every rental of this LAND (`history`), newest first, paged by offset as the rentals service reads it
        { contractAddresses: [contractAddress], tokenId, status: ["executed", "claimed"], history: true, sortDirection: "desc", limit: RENTALS_PER_PAGE, offset: (page - 1) * RENTALS_PER_PAGE },
        { client: shopClient(), signal },
      ),
    { keepPrevious: true },
  );
  const rows = history.data?.results ?? [];
  const total = history.data?.total ?? 0;
  useStayInRange(history, rows.length, total, page, RENTALS_PER_PAGE, ["land-rental-history", contractAddress, tokenId], setPage);
  const shownPage = useShownPage(history, page);
  if (!rows.length) {
    if (history.error) return failed ? <>{failed(history.refetch)}</> : null;
    return history.data && total === 0 ? <>{empty}</> : null;
  }
  return (
    <HistoryTable
      title="Latest rentals"
      testId="land-rentals"
      columns={[{ title: "Lessor" }, { title: "Tenant" }, { title: "Started at" }, { title: "Days" }, { title: "Price" }]}
      rows={rows.map((r) => {
        const chosen = r.periods.find((p) => p.maxDays === r.rentedDays) ?? r.periods[0];
        return [
          r.lessor ? <LinkedProfile key="lessor" address={r.lessor} /> : "-",
          r.tenant ? <LinkedProfile key="tenant" address={r.tenant} /> : "-",
          eventDate(r.startedAt ?? 0),
          `${r.rentedDays ?? 0} days`,
          chosen ? <InlineMana key="price" wei={chosen.pricePerDay} network={r.network} /> : "-",
        ];
      })}
      page={shownPage}
      total={history.data?.total ?? rows.length}
      perPage={RENTALS_PER_PAGE}
      onPage={setPage}
    />
  );
}

function BidList({
  contractAddress,
  tokenId,
  account,
  locked = false,
  empty = null,
  failed,
}: {
  contractAddress: string;
  tokenId: string;
  account: string | null;
  /** Offers are locked (the Rentals contract holds the LAND, or a parcel is inside an estate): a bidder can still cancel, but not update or accept. */
  locked?: boolean;
  /** Shown once a read answers with no open offers. */
  empty?: ReactNode;
  /** Shown when the read fails, given another try. */
  failed?: (retry: () => void) => ReactNode;
}) {
  const bids = useShopQuery(["land-bids", contractAddress, tokenId], () => fetchBidsByAsset(shopClient(), { contractAddress, tokenId }, { status: "open" }));
  // Updating, accepting and cancelling a LAND bid are Ethereum transactions (useLandActions).
  const actions = useLandActions();
  const rows: Bid[] = bids.data?.results ?? [];
  if (!rows.length) {
    if (bids.error) return failed ? <>{failed(bids.refetch)}</> : null;
    return bids.data ? <>{empty}</> : null;
  }
  const params = { contractAddress, tokenId };
  return (
    <div className="shop-landtoken__bids" data-testid="land-bids">
      <h2 className="shop-landpdp__sr">Offers</h2>
      <div className="shop-landtoken__bid-list">
        {rows.map((bid) => {
          const isBidder = !!account && sameAddress(account, bid.bidder);
          const isSeller = !!account && sameAddress(account, bid.seller);
          // While offers are locked a bidder can still withdraw, but nobody updates or accepts.
          const canUpdate = actions && isBidder && !bid.tradeId && !locked;
          const answer = !actions ? null : isSeller && !locked ? "Accept" : isBidder ? "Cancel" : null;
          return (
            <div key={bid.id} className="shop-landtoken__bid-row">
              <div className="shop-landtoken__stat">
                <div className="shop-landtoken__stat-sub">From</div>
                <LinkedProfile address={bid.bidder} />
              </div>
              <div className="shop-landtoken__stat">
                <div className="shop-landtoken__stat-sub">Created</div>
                <div className="shop-landtoken__stat-value">{relativeTime(epochMs(bid.createdAt))}</div>
              </div>
              <div className="shop-landtoken__stat">
                <div className="shop-landtoken__stat-sub">Price</div>
                <div className="shop-landtoken__stat-value">
                  <InlineMana wei={bid.price} network={bid.network} />
                </div>
              </div>
              <div className="shop-landtoken__stat">
                <div className="shop-landtoken__stat-sub">Time Left</div>
                <div className="shop-landtoken__stat-value">{relativeTime(epochMs(bid.expiresAt)).replace(/^in /, "")}</div>
              </div>
              {canUpdate || answer ? (
                <div className="shop-landtoken__bid-actions">
                  {canUpdate ? (
                    <Link className="shop-landtoken__small shop-landtoken__small--primary" to={shopPath("tokenBid", params)}>
                      Update
                    </Link>
                  ) : null}
                  {answer ? (
                    <Link className="shop-landtoken__small" to={`${shopPath("tokenBids", params)}?bid=${encodeURIComponent(bid.id)}`}>
                      {answer}
                    </Link>
                  ) : null}
                </div>
              ) : null}
            </div>
          );
        })}
      </div>
    </div>
  );
}

export function relativeTime(ms: number, now: number = Date.now()): string {
  const future = ms >= now;
  const minutes = Math.round(Math.abs(ms - now) / 60_000);
  let words: string;
  if (minutes < 1) words = "less than a minute";
  else if (minutes < 45) words = `${minutes} minute${minutes === 1 ? "" : "s"}`;
  else if (minutes < 90) words = "about 1 hour";
  else if (minutes < 1440) words = `about ${Math.round(minutes / 60)} hours`;
  else if (minutes < 2520) words = "1 day";
  else if (minutes < 43200) words = `${Math.round(minutes / 1440)} days`;
  else if (minutes < 86400) {
    const m = Math.round(minutes / 43200);
    words = `about ${m} month${m === 1 ? "" : "s"}`;
  } else {
    const months = Math.floor(minutes / 43200);
    if (months < 12) words = `${months} months`;
    else {
      const years = Math.floor(months / 12);
      const rest = months % 12;
      const y = `${years} year${years === 1 ? "" : "s"}`;
      words = rest < 3 ? `about ${y}` : rest < 9 ? `over ${y}` : `almost ${years + 1} years`;
    }
  }
  return future ? `in ${words}` : `${words} ago`;
}
