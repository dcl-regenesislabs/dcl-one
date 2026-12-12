// from: shop@2d3bf62:app/src/pages/MyFavorites.tsx, app/src/pages/MyFavorites.styles.ts,
//       app/src/components/EmptyState/EmptyState.tsx (favorites-empty.svg vendored from app/src/assets/empty);
//       marketplace@3bf3662f:webapp/src/components/ListsPage (the signed-in "My lists" tab, which upstream Shop lacks)
// Copyright 2020 Metaverse Holdings Ltd. (marketplace), Apache-2.0.

import { useQuery } from "@tanstack/react-query";
import { useEffect, useMemo, useState } from "react";
import { Link, useHref, useLinkClickHandler, useNavigate, useSearchParams } from "react-router";

import { Button, ShopFavoriteLists, ShopFavoritesView, ShopSavedItems } from "@dcl/one-ui";
import SuggestedForYouRow from "../../discovery/components/SuggestedForYouRow";
import { useSeo } from "../../discovery/catalogue-document";
import { shopPath } from "@shop/route-pages";
import { useShopWallet } from "@dcl/one-ui/apps/shop/wallet-account";
import { sitesShopClient as shopClient } from "@/data/lib/auth/shop-client";
import { fetchLists } from "@shop/market/lib/favorites";
import { shopFavorites, useFavorites } from "../store/favorites";
import { useMarketplace } from "@dcl/one-ui/apps/shop/capabilities";
import ItemCard from "../components/ItemCard";
import { ListEditor } from "../components/ListEditor";
import SaveToLists from "../components/SaveToLists";
import { EnsureQueryClient, LoadFailure } from "../components/kit";
import "../../discovery/components/browselayout.css";

const PAGE_SIZE = 24;

const SUGGESTED_EXCLUDE_CAP = 20;

const TITLE = "My Favorites";
const SUGGESTED_TITLE = "More like what you saved";

function SavedItems({ hasTabs }: { hasTabs: boolean }) {
  const { items, status, error, account } = useFavorites();
  const itemsPath = shopPath("items");
  const itemsHref = useHref(itemsPath);
  const openItems = useLinkClickHandler<HTMLAnchorElement>(itemsPath);
  // Lists are the old Marketplace's (market/access-rule.ts): anyone signed in may keep them, with the rollout on.
  const lists = useMarketplace("everyone") && !!account;
  const [visible, setVisible] = useState(PAGE_SIZE);
  const [picking, setPicking] = useState<{ key: string; name: string } | null>(null);
  const list = useMemo(() => Object.values(items), [items]);
  const exclude = useMemo(() => list.slice(0, SUGGESTED_EXCLUDE_CAP).map((item) => item.key), [list]);

  if (status === "error") return <LoadFailure error={error} what="Your favorites" onRetry={() => shopFavorites.retry()} />;
  return (
    <ShopSavedItems
      count={list.length}
      loading={status === "loading"}
      hasTabs={hasTabs}
      updateFailed={!!error}
      hasMore={status !== "loading" && visible < list.length}
      onLoadMore={() => setVisible((v) => v + PAGE_SIZE)}
      exploreHref={itemsHref}
      onExplore={openItems}
      picker={picking && <SaveToLists itemKey={picking.key} itemName={picking.name} onClose={() => setPicking(null)} />}
      suggestions={<SuggestedForYouRow title={SUGGESTED_TITLE} exclude={list.length ? exclude : undefined} />}
    >
      {list.slice(0, visible).map((item) => (
        <ItemCard
          key={item.key}
          item={item}
          saved
          onToggleSave={() => shopFavorites.toggle(item)}
          actions={
            lists && (
              <Button size="sm" variant="secondary" onClick={() => setPicking({ key: item.key, name: item.name })}>
                Add to a list
              </Button>
            )
          }
        />
      ))}
    </ShopSavedItems>
  );
}

export function ListsOverview({ account }: { account: string }) {
  const navigate = useNavigate();
  const [creating, setCreating] = useState(false);
  const lists = useQuery({ queryKey: ["favorite-lists", account], queryFn: () => fetchLists(shopClient(), { first: 100, sortBy: "updatedAt", sortDirection: "desc" }) });
  const own = (lists.data?.results ?? []).filter((l) => !l.isDefaultList);
  return (
    <ShopFavoriteLists
      creating={creating}
      onCreate={() => setCreating(true)}
      loading={lists.isPending}
      error={lists.isError ? <LoadFailure error={lists.error} what="Your lists" onRetry={() => void lists.refetch()} /> : null}
      editor={creating && <ListEditor onCancel={() => setCreating(false)} onSaved={(list) => navigate(shopPath("favoriteList", { listId: list.id }))} />}
      rows={own.map((list) => ({ ...list, link: <Link to={shopPath("favoriteList", { listId: list.id })}>{list.name}</Link> }))}
    />
  );
}

export default function MyFavorites() {
  const { account } = useShopWallet();
  const [params, setParams] = useSearchParams();
  // The lists tab: anyone signed in, with the rollout on (market/access-rule.ts `everyone`).
  const marketplace = useMarketplace("everyone");
  const tab = params.get("tab") === "lists" && account && marketplace ? "lists" : "saved";
  useSeo({ title: TITLE, noindex: true });
  useEffect(() => {
    shopFavorites.reloadFor(account);
  }, [account]);
  const hasTabs = !!account && marketplace;
  return (
    <EnsureQueryClient>
      <ShopFavoritesView tab={tab} onTabChange={hasTabs ? (next) => setParams(next === "lists" ? { tab: "lists" } : {}, { replace: true }) : undefined}>
        {tab === "lists" && account ? <ListsOverview account={account} /> : <SavedItems hasTabs={hasTabs} />}
      </ShopFavoritesView>
    </EnsureQueryClient>
  );
}
