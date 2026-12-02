// from: shop@94584a5c:app/src/lib/wearable-rules.ts
// What an equipped wearable hides, from its Catalyst entity (`hides`, `replaces`, and a skin covering
// the whole body), so a try-on on the shopper's avatar does not hide the very item being tried; and
// whether the creator blocked VRM export. Fail-soft: no answer leaves the avatar alone and shows no
// badge.

import type { WearableRule } from "@shop/detail/lib/wearableRules";
import { shopPeers } from "@web-core/shop-content";
import { peerUrlFor } from "@shop/detail/lib/urn";
import { fetchEntities, type Entity } from "../../../../../sites/src/features/wearable-preview/outfit";

/** The Catalyst the item's entities are read from: the item's network's peer, else the host's base. */
export function entityBase(urns: string[]): string {
  return peerUrlFor(urns, shopPeers());
}

/**
 * The one Catalyst every URN's network reads from, or undefined when they span peers (a host that names a peer for one
 * network, and an outfit with items on two): no single peer then serves the whole outfit. An off-chain URN (the body
 * shape) does not decide: every peer serves the base avatars. Any other URN does, a collections-v1 wearable included,
 * since a peer named for one network may not serve another's items.
 */
export function sharedEntityBase(urns: string[]): string | undefined {
  const networked = urns.filter((urn) => !urn.includes(":off-chain:"));
  if (networked.length === 0) return entityBase(urns);
  const peers = new Set(networked.map((urn) => entityBase([urn])));
  return peers.size === 1 ? [...peers][0] : undefined;
}

/**
 * Entities by lowercased pointer, through the preview's entity cache: what is read here under `base`, a preview given
 * the same base does not read again.
 */
function readEntities(urns: string[], base: string = entityBase(urns)): Promise<Map<string, Entity>> {
  return fetchEntities(base, urns);
}

/** Whether VRM export is blocked for the wearable; null when it could not be read (no badge on a guess). */
export async function fetchVrmExportBlocked(urn: string): Promise<boolean | null> {
  try {
    const data = (await readEntities([urn])).get(urn.toLowerCase())?.metadata?.data;
    return data ? !!data.blockVrmExport : null;
  } catch {
    return null;
  }
}

/**
 * The rules for a list of equipped URNs, in the order asked; unknown URNs are absent. `alsoRead` (the body and the
 * item the preview mounts next) goes in the same request, so the preview finds those entities cached.
 */
export async function fetchWearableRules(urns: string[], alsoRead: string[] = [], base?: string): Promise<WearableRule[]> {
  if (urns.length === 0 && alsoRead.length === 0) return [];
  try {
    const entities = await readEntities([...urns, ...alsoRead], base);
    return urns.flatMap((urn) => {
      const data = entities.get(urn.toLowerCase())?.metadata?.data;
      return data?.category ? [{ urn, category: data.category, hides: data.hides ?? [], replaces: data.replaces ?? [] }] : [];
    });
  } catch {
    return [];
  }
}
