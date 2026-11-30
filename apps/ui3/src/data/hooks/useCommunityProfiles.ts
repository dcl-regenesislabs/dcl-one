import { useQuery } from "@tanstack/react-query";
import type { CommunityMember } from "../catalyst/communities";
import { fetchCommunityProfiles, memberName } from "@web-core/catalyst/memberProfiles";
import { sameOriginContentUrl } from "@web-core/catalyst/profile";
import { asAddress } from "@web-core/profile/address";
import { STALE } from "../queryKeys";

export function useCommunityProfiles(members: CommunityMember[], enabled: boolean) {
  const addresses = [...new Set(members.filter(member => !memberName(member.name) || !member.profilePictureUrl)
    .map(member => asAddress(member.memberAddress)).filter((address): address is string => !!address))].sort();
  const profiles = useQuery({
    queryKey: ["community-member-profiles", addresses],
    queryFn: ({ signal }) => fetchCommunityProfiles(addresses, { signal }),
    enabled: enabled && addresses.length > 0,
    staleTime: STALE.profile,
    retry: false,
  });
  return members.map(member => {
    const profile = profiles.data?.[member.memberAddress.toLowerCase()];
    return { ...member, name: memberName(member.name) || profile?.name || "",
      profilePictureUrl: sameOriginContentUrl(member.profilePictureUrl || profile?.picture || ""),
      hasClaimedName: profile?.claimed ?? member.hasClaimedName };
  });
}
