import { asAddress } from "../profile/address";
import { sendJSON, type RequestOpts } from "./client";
import { parseProfileEnvelope, profileFaceUrl } from "./profile";

export type MemberProfile = { name: string; picture: string | null; claimed: boolean | null };

/**
 * The node's batch of profiles for a name and a face: `/lambdas/profiles`' answer (`{ ids }` in,
 * `[{ timestamp, avatars }]` out), claimed-name check included, with every avatar's items left out,
 * so it reads no item ownership.
 */
export const PROFILE_FACES_PATH = "/shop-api/v1/profiles/faces";
/** The same answer with the items, which every node serves. */
export const PROFILES_PATH = "/lambdas/profiles";

/**
 * `post` to the faces read, and once more to `/lambdas/profiles` when the node answers 404: a node
 * that serves no faces read, or this site deployed ahead of the node's APIs.
 */
export async function postProfileFaces<T>(post: (path: string) => Promise<T>): Promise<T> {
  try {
    return await post(PROFILE_FACES_PATH);
  } catch (error) {
    if ((error as { status?: unknown } | null)?.status !== 404) throw error;
    return post(PROFILES_PATH);
  }
}
export const memberName = (name: string) => asAddress(name) ? "" : name.trim();

export async function fetchCommunityProfiles(addresses: string[], opts: RequestOpts = {}) {
  const profiles: Record<string, MemberProfile> = {};
  for (let i = 0; i < addresses.length; i += 100) {
    const ids = addresses.slice(i, i + 100);
    const batch = await postProfileFaces((path) => sendJSON<unknown[]>(path, { ...opts, body: { ids } }));
    for (const envelope of batch ?? []) {
      // One unreadable profile must not cost the rest of its batch their names.
      let avatars;
      try {
        avatars = parseProfileEnvelope(envelope).avatars;
      } catch {
        continue;
      }
      for (const avatar of avatars) {
        const address = asAddress(avatar.ethAddress) ?? asAddress(avatar.userId);
        if (address) profiles[address] = { name: memberName(avatar.name ?? ""), picture: profileFaceUrl(avatar), claimed: avatar.hasClaimedName };
      }
    }
  }
  return profiles;
}
