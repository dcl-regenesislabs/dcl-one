import { z } from "zod";

import { CatalystError, getJSON } from "../client";
import type { GetOptions } from "../client";
import { ETH_ADDRESS_RE } from "../format/address";

const AvatarSchema = z.object({
  userId: z.string().optional(),
  name: z.string().optional(),
  ethAddress: z.string().optional(),
  avatar: z.object({ snapshots: z.object({ face256: z.string().nullish() }).nullish() }).nullish(),
});

const ProfileLambdaSchema = z.object({
  avatars: z.array(AvatarSchema),
});
type ProfileLambda = z.infer<typeof ProfileLambdaSchema>;

export type ReferrerVM = {
  /** The inviter's display name, as decentraland.org shows it: the profile's first avatar name, trimmed. */
  name: string | null;
  address: string | null;
  resolved: boolean;
  /** The avatar's 256px face snapshot as the profile names it; the invite's card resolves it through `faceUrl`. */
  face256: string | null;
};

function toReferrerVM(profile: ProfileLambda, address: string): ReferrerVM {
  const a = profile.avatars[0];
  const name = a?.name?.trim() || null;
  const face = a?.avatar?.snapshots?.face256?.trim();
  return {
    name,
    address,
    resolved: Boolean(a),
    face256: face || null,
  };
}

export function referrerFromAddress(address: string | null): ReferrerVM {
  return { name: null, address, resolved: false, face256: null };
}

/** The wallet an invite names: the address itself, or the owner of the NAME. None when the NAME has no owner; a lookup that fails, or answers an owner that is not an address, throws. */
export async function resolveReferrerAddress(referrer: string, opts: GetOptions = {}): Promise<string | null> {
  const p = referrer.trim();
  if (ETH_ADDRESS_RE.test(p)) return p.toLowerCase();
  if (!p) return null;
  const raw = await getJSON<{ owner?: unknown } | null>(`/lambdas/names/${encodeURIComponent(p)}/owner`, opts).catch((err) => {
    if (err instanceof CatalystError && err.status === 404) return null;
    throw err;
  });
  const owner = raw?.owner;
  if (owner == null) return null;
  if (typeof owner !== "string" || !ETH_ADDRESS_RE.test(owner)) throw new Error("Catalyst returned a NAME owner that is not an address");
  return owner.toLowerCase();
}

export async function fetchReferrerProfile(
  address: string,
  opts: GetOptions = {},
): Promise<ReferrerVM> {
  const lower = address.toLowerCase();
  const raw = await getJSON<unknown>(`/lambdas/profiles/${encodeURIComponent(lower)}`, opts);
  return toReferrerVM(ProfileLambdaSchema.parse(raw), lower);
}
