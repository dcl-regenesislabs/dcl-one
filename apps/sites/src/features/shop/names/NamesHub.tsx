// from: marketplace@f3956826:webapp/src/components/NamesPage/{NamesPage,ClaimNamePage/ClaimNamePage}.tsx
// (the two NAME routes: /names/claim and /names/browse), shop@2d3bf62:app/src/pages/NamesPage.tsx,
// shop@2d3bf62:app/src/pages/Assets.tsx (the collectibles grid's useSeo, which wins over NamesPage's)
// Copyright 2020 Metaverse Holdings Ltd. Licensed under the Apache License, Version 2.0.
// The NAMEs page: the breadcrumb and the UNIQUE NAME / RESALE NAME pills over the section picked. RESALE NAME is the
// Marketplace's (market/access.tsx), so its pill shows only with it, and a resale link without it lands on UNIQUE NAME.
import { useEffect } from "react";
import { Link, useSearchParams } from "react-router";

import { ShopNamesTabs, useChromeAuth, type ShopNamesSection } from "@dcl/one-ui";
import type { ShopClient } from "@shop/api/shop";
import { SHOP_BASE } from "@shop/route-aliases";
import { useSeo } from "../discovery/catalogue-document";
import { useMarketplaceAccess } from "@dcl/one-ui/apps/shop/capabilities";
import { isIapMode } from "@dcl/one-ui/apps/shop/iap";
import NamesBrowse from "./NamesBrowse";
import NamesPage, { type NamesPageProps } from "./NamesPage";
import "./names.css";

const CLAIM_SEO = {
  title: "Browse Collectibles",
  description: "Browse thousands of wearables and emotes for your Decentraland avatar. Filter by category, rarity, and price to find your next look.",
};

export type NamesHubProps = NamesPageProps & { client?: ShopClient };

export default function NamesHub(props: NamesHubProps) {
  const [params, setParams] = useSearchParams();
  // While the access is pending a resale link waits, rather than mounting the claim page (its SEO and reads) first.
  // NAME resales settle on Ethereum, which only a web3 wallet can pay gas on.
  const access = useMarketplaceAccess("web3");
  const auth = useChromeAuth();
  const asked = params.get("section") === "resale";
  const section: ShopNamesSection = access === "on" && asked ? "resale" : "unique";
  const iapMode = props.modal?.iapMode ?? isIapMode();
  useSeo(section === "resale" || (asked && access === "pending") ? {} : CLAIM_SEO);
  // A resale link without the Marketplace shows UNIQUE NAME: the URL drops the section, so a later pending answer
  // (a sign-in resolving) can't swap the claim page, and what was typed in it, for the waiting state.
  useEffect(() => {
    if (!asked || access !== "off") return;
    setParams(
      (current) => {
        const next = new URLSearchParams(current);
        next.delete("section");
        return next;
      },
      { replace: true },
    );
  }, [asked, access, setParams]);
  if (asked && access === "pending") return <div className="shop-names" data-testid="names-pending" aria-busy="true" />;
  const pick = (next: ShopNamesSection) => {
    if (next !== section) setParams(next === "resale" ? { section: "resale" } : {});
  };
  return (
    <div className="shop-names" data-section={section}>
      <nav className="shop-names__crumbs" aria-label="Breadcrumb">
        <Link to={`${SHOP_BASE}/items`}>Collectibles</Link>
        <span aria-hidden="true">{"   >   "}</span>
        <span aria-current="page">NAMEs</span>
      </nav>
      <div className="shop-names__body" data-section={section}>
        <ShopNamesTabs section={section} onSection={pick} resale={access === "on"} />
        {section === "resale" ? (
          <NamesBrowse client={props.client} />
        ) : (
          <NamesPage
            avatar={auth.signedIn ? auth.bodyUrl : undefined}
            account={auth.signedIn && auth.account ? auth.account : undefined}
            {...props}
            modal={{ ...props.modal, iapMode }}
          />
        )}
      </div>
    </div>
  );
}
