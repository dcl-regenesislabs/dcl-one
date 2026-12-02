import { useRef, useState, type RefObject } from "react";
import { useInfiniteQuery, useQueries } from "@tanstack/react-query";
import { Link } from "react-router";

import { ProfileFriendsButton, ProfileFriendsDialog } from "@dcl/one-ui";

import type { AuthIdentity } from "@/data/lib/auth/types";
import { shortAddress } from "@/data/lib/catalyst/format/address";
import { friendProfilesQuery, friendsListQuery } from "@/data/lib/friends/queries";

import { profileHref } from "./tabs";

function ProfileFriendsList({
  identity,
  mutualOf,
  close,
  count,
  triggerRef,
  fallbackFocusRef,
}: {
  identity: AuthIdentity;
  mutualOf?: string;
  count: number;
  close: () => void;
  triggerRef: RefObject<HTMLButtonElement | null>;
  fallbackFocusRef?: RefObject<HTMLButtonElement | null>;
}) {
  const list = useInfiniteQuery(friendsListQuery(identity, mutualOf));
  const addresses = [...new Set(list.data?.pages.flatMap((page) => page.addresses) ?? [])];
  const profilePages = useQueries({
    queries: list.data?.pages.map((page) => friendProfilesQuery(identity, page.addresses)) ?? [],
  });
  const profiles = Object.assign({}, ...profilePages.map((page) => page.data ?? {})) as NonNullable<
    (typeof profilePages)[number]["data"]
  >;
  return (
    <ProfileFriendsDialog
      mutual={Boolean(mutualOf)}
      total={list.data?.pages.at(-1)?.total ?? count}
      friends={
        list.data
          ? addresses.map((address) => {
              const addressLabel = shortAddress(address);
              return {
                key: address,
                href: profileHref(address),
                name: profiles[address]?.name || addressLabel,
                addressLabel,
                picture: profiles[address]?.picture ?? undefined,
              };
            })
          : undefined
      }
      pending={list.isPending}
      failed={list.isError && !list.data}
      showMore={list.hasNextPage}
      loadingMore={list.isFetchingNextPage}
      moreFailed={list.isFetchNextPageError}
      close={close}
      onRetry={() => void list.refetch()}
      onMore={() => void list.fetchNextPage()}
      returnFocusRef={triggerRef}
      returnFocusFallbackRef={fallbackFocusRef}
      linkComponent={Link}
    />
  );
}

export function ProfileFriendsAction({
  identity,
  count,
  mutualOf,
  fallbackFocusRef,
}: {
  identity: AuthIdentity;
  count?: number;
  mutualOf?: string;
  fallbackFocusRef?: RefObject<HTMLButtonElement | null>;
}) {
  const triggerRef = useRef<HTMLButtonElement>(null);
  const [openCount, setOpenCount] = useState<number | null>(null);
  const showButton = count !== undefined && (!mutualOf || count > 0);

  return (
    <>
      {showButton ? (
        <ProfileFriendsButton
          mutual={Boolean(mutualOf)}
          count={count}
          triggerRef={triggerRef}
          onOpen={() => setOpenCount(count)}
        />
      ) : null}
      {openCount !== null ? (
        <ProfileFriendsList
          identity={identity}
          mutualOf={mutualOf}
          count={openCount}
          close={() => setOpenCount(null)}
          triggerRef={triggerRef}
          fallbackFocusRef={fallbackFocusRef}
        />
      ) : null}
    </>
  );
}
