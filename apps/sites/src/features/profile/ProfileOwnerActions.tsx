import { ProfileInviteButton } from "@dcl/one-ui";

import { useAuth } from "@/data/lib/auth/index";
import type { ProfileVM } from "@/data/lib/catalyst/social/profile";
import { profileReferralHandle, referralInviteUrl } from "@/data/lib/catalyst/social/referrals";
import { signsFor } from "@/data/lib/profile/queries";

import { useFriendsCount } from "../friends/hooks";
import { useProfileFlags } from "./hooks";
import { ProfileFriendsAction } from "./ProfileFriendsList";

export function ProfileFriendsCount({ address }: { address: string }) {
  const { identity } = useAuth();
  const ownIdentity = signsFor(identity, address) ? identity : null;
  const count = useFriendsCount(ownIdentity).data;
  if (!ownIdentity || count === undefined) return null;
  return <ProfileFriendsAction key={ownIdentity.signer} identity={ownIdentity} count={count} />;
}

export function ProfileInviteFriends({ profile }: { profile: ProfileVM }) {
  const { identity } = useAuth();
  const own = signsFor(identity, profile.address);
  const flags = useProfileFlags(own);
  if (!own || flags.data?.referral !== true) return null;
  const origin = typeof window === "undefined" ? "" : window.location.origin;
  return <ProfileInviteButton href={referralInviteUrl(origin, profileReferralHandle(profile))} />;
}
