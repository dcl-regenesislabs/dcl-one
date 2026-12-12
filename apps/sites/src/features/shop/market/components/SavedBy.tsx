// from: marketplace@784c4af4:webapp/src/components/Modals/FavoritesModal/FavoritesModal.tsx (who saved an item, opened
//       from the item page's favorites counter; the first page on open, more as the list is read) and
//       webapp/src/modules/translation/locales/en.json (favorites_modal.title, favorites_modal.empty)
// Copyright 2020 Metaverse Holdings Ltd. (marketplace), Apache-2.0.
// Upstream's disclaimer ("Only accounts with more than 1 VP are counted") is left out: the Shop's picks route has no
// voting table and lists every account that saved the item, the same set its counter counts.

import type { RefObject } from "react";
import { Modal, ShopLoadMore as LoadMore } from "@dcl/one-ui";
import { useInfiniteQuery } from "@tanstack/react-query";
import { Link } from "react-router";

import { pdpText } from "@shop/detail/lib/copy";

import { useProfiles } from "@dcl/one-ui/apps/shop/useShopProfiles";
import { shortAddress } from "@shop/model/address";
import { shopPath } from "@shop/route-pages";
import { useMarketplace } from "@dcl/one-ui/apps/shop/capabilities";
import { sitesShopClient as shopClient } from "@/data/lib/auth/shop-client";
import { fetchWhoPicked } from "@shop/market/lib/favorites";
import { EnsureQueryClient, LoadFailure, Loading } from "./kit";
import styles from "./SavedBy.module.css";

export const SAVED_BY_PAGE = 50;

type Props = { itemKey: string; name: string; onClose: () => void; returnFocusRef: RefObject<HTMLButtonElement | null> };

export default function SavedBy(props: Props) {
  return (
    <EnsureQueryClient>
      <SavedByDialog {...props} />
    </EnsureQueryClient>
  );
}

function SavedByDialog({ itemKey, name, onClose, returnFocusRef }: Props) {
  // An account's page is the Marketplace's (market/access.tsx): without it the names are not links.
  // An account's public page is for anyone (market/access-rule.ts `everyone`).
  const marketplace = useMarketplace("everyone");
  const q = useInfiniteQuery({
    queryKey: ["saved-by", itemKey],
    queryFn: ({ pageParam }) => fetchWhoPicked(shopClient(), itemKey, { first: SAVED_BY_PAGE, skip: pageParam }),
    initialPageParam: 0,
    // A failed read says so, with its retry: the reader chooses to ask again.
    retry: false,
    // Read afresh on each open: a save made since the last open belongs in the list.
    refetchOnMount: "always",
    getNextPageParam: (last, pages) => {
      const read = pages.reduce((n, p) => n + p.addresses.length, 0);
      return last.addresses.length > 0 && read < last.total ? read : undefined;
    },
  });
  // Offset pages over a list that grows can repeat an address at a page edge: each account is listed once.
  const addresses = [...new Set(q.data?.pages.flatMap((p) => p.addresses) ?? [])];
  const profiles = useProfiles(addresses);
  return (
    <Modal title={pdpText("savedBy.title")} description={name} onClose={onClose} returnFocusRef={returnFocusRef}>
      {q.isPending ? (
        <Loading label={pdpText("savedBy.loading")} />
      ) : q.isError && addresses.length === 0 ? (
        <LoadFailure error={q.error} what={pdpText("savedBy.what")} onRetry={() => void q.refetch()} />
      ) : addresses.length === 0 ? (
        <p className={styles.empty}>{pdpText("savedBy.empty")}</p>
      ) : (
        <>
          <ul className={styles.list} data-testid="saved-by-list">
            {addresses.map((address) => {
              const named = profiles[address.toLowerCase()]?.name;
              return (
                <li key={address}>
                  {marketplace ? (
                    <Link to={shopPath("account", { address })} title={address} onClick={onClose}>
                      <strong>{named || shortAddress(address)}</strong>
                      {named ? <span>{shortAddress(address)}</span> : null}
                    </Link>
                  ) : (
                    <div className={styles.account} title={address}>
                      <strong>{named || shortAddress(address)}</strong>
                      {named ? <span>{shortAddress(address)}</span> : null}
                    </div>
                  )}
                </li>
              );
            })}
          </ul>
          <LoadMore hasNextPage={q.hasNextPage} isFetching={q.isFetchingNextPage} isError={q.isFetchNextPageError} onLoadMore={() => void q.fetchNextPage()} auto={false} />
        </>
      )}
    </Modal>
  );
}
