import {
  Button,
  CommunityCard,
  CopyFeedback,
  EmptyState,
  JumpInCTA,
  Spinner,
  Tag
} from '../../../index'
import { GeneralCheck, GeneralCopy, NavbarCommunities } from '../../../foundations/icons'

import styles from './ProfileCommunities.module.css'

const OWNER_EMPTY_TITLE = 'No communities yet'
const MEMBER_EMPTY = 'This member has not joined any communities yet.'

function countLabel(shown: number, total: number): string {
  const noun = (n: number) => (n === 1 ? '1 community' : `${n} communities`)
  return total > shown ? `Showing ${shown} of ${noun(total)}` : noun(shown)
}

type CommunityCardInfo = {
  id: string
  picture: string
  href: string
  copyHref: string
  name: string
  joined: boolean
  role?: string
  privacy?: 'private' | 'public'
  members?: string
}

function ProfileCommunityCard({ community }: { community: CommunityCardInfo }) {
  const view = community.joined ? 'Joined' : 'View'
  return (
    <li>
      <CommunityCard
        name={community.name}
        href={community.href}
        openLabel={`${view} ${community.name}`}
        image={community.picture}
        imageFallback={<NavbarCommunities size={48} aria-hidden="true" />}
        privacy={community.privacy ?? null}
        membersLabel={community.members}
        labels={{ public: 'Public', private: 'Private', view }}
        coverBadge={
          community.role ? (
            <Tag variant="role" appearance="emphasized">
              {community.role}
            </Tag>
          ) : undefined
        }
        viewIcon={community.joined ? <GeneralCheck size={16} aria-hidden="true" /> : undefined}
        secondaryAction={
          <CopyFeedback
            value={community.copyHref}
            successAnnouncement="Community link copied."
            errorAnnouncement="Couldn't copy the community link."
          >
            {(copy, state) => (
              <Button
                variant="secondaryLight"
                size="md"
                viewport="responsive"
                iconOnly
                aria-label={`Copy link to ${community.name}`}
                onClick={copy}
              >
                {state === 'copied' ? (
                  <GeneralCheck size={16} aria-hidden="true" />
                ) : (
                  <GeneralCopy size={16} aria-hidden="true" />
                )}
              </Button>
            )}
          </CopyFeedback>
        }
      />
    </li>
  )
}

export function ProfileCommunities({
  own,
  communities,
  total,
  failed,
  retry,
  exploreHref
}: {
  own: boolean
  communities?: readonly CommunityCardInfo[]
  total?: number
  failed: boolean
  retry: () => void
  exploreHref: string
}) {
  const empty = !failed && communities?.length === 0
  return (
    <div className={styles.root}>
      {/* One live region, always mounted, so a screen reader hears how loading ended. */}
      <p className={communities?.length ? styles.count : styles.status} role="status">
        {failed ? (
          'Communities are unavailable right now.'
        ) : !communities ? (
          <>
            <Spinner variant="light" className={styles.spinner} aria-hidden="true" />
            <span className={styles.visuallyHidden}>Loading communities</span>
          </>
        ) : communities.length > 0 ? (
          countLabel(communities.length, total ?? communities.length)
        ) : own ? (
          // The empty message below shows this title; the region only announces it.
          <span className={styles.visuallyHidden}>{OWNER_EMPTY_TITLE}</span>
        ) : (
          <span className={styles.note}>{MEMBER_EMPTY}</span>
        )}
      </p>
      {failed ? (
        <div className={styles.errorAction}>
          <Button variant="secondary" size="md" onClick={retry}>
            Try again
          </Button>
        </div>
      ) : null}
      {empty && own ? (
        <EmptyState
          size="lg"
          iconWash
          icon={<NavbarCommunities size={48} />}
          title={OWNER_EMPTY_TITLE}
          titleAnnouncedSeparately
          subtitle="Jump into Decentraland and join the community that better aligns with you. You can also create your own!"
          actions={<JumpInCTA href={exploreHref} size="lg" label="Explore communities" />}
        />
      ) : null}
      {communities?.length ? (
        <ul className={styles.grid}>
          {communities.map((community) => (
            <ProfileCommunityCard key={community.id} community={community} />
          ))}
        </ul>
      ) : null}
    </div>
  )
}
