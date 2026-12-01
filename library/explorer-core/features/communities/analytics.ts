import { track } from '../../lib/analytics'

export function trackCommunityProfileClick(communityId: string): void {
  track('open_community_profile', { community_id: communityId })
}
