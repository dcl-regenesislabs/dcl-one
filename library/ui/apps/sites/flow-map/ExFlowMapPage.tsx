import type { ComponentType } from 'react'

import FlowMapPage, { Hourglass } from './FlowMapPage'
import type { LinkComponentProps } from './FlowMapPage'
import styles from './FlowMapPage.module.css'
import {
  EXPLORER_ASCII_SOURCE as ASCII_SOURCE,
  EXPLORER_MACHINE_PATHS as MACHINE_PATHS,
  EXPLORER_SECTIONS as SECTIONS,
  EXPLORER_STATS as STATS
} from '../../../../web-core/flow-map'

type ExFlowMapPageProps = {
  LinkComponent?: ComponentType<LinkComponentProps>
}

export default function ExFlowMapPage({ LinkComponent = undefined }: ExFlowMapPageProps) {
  return (
    <FlowMapPage
      LinkComponent={LinkComponent}
      sections={SECTIONS}
      stats={STATS}
      ascii={ASCII_SOURCE}
      copy={{
        backHref: '/play',
        backLabel: '\u{2190} Play',
        crumb: 'sites / explorer / map',
        lede: (
          <>
            The click/state sitemap of the Explorer, the /play web client. Nodes are URLs, screens
            and engine states; every edge is <strong>one user click</strong>, or a{' '}
            <strong className={styles.ledeLoad}>
              <Hourglass className={styles.inlineHourglass} /> load
            </strong>{' '}
            whenever the product makes you wait more than 100&thinsp;ms: engine boot, profile
            deploys, travel. Hover or focus anything to light its full path. Surveyed against the
            shared HUD, the Explorer page core and the engine crates.
          </>
        ),
        machineTitle: (m) => MACHINE_PATHS[m] ?? m,
        asciiLabel: 'Explorer sitemap, ascii original',
        honesty: (
          <>
            Source of truth: the shared HUD in <code>library/ui/apps/hud</code>, the page core and
            its engine protocol in <code>library/explorer-core</code> (
            <code>engine/protocol.ts</code>), the Sites host in{' '}
            <code>apps/bevy-explorer/src/play</code> and the engine in{' '}
            <code>rendering/bevy-explorer/source</code>; each section&#x2019;s chips name its files.
            Wire names (<code>sendChat</code>, <code>friendAction</code>, <code>setSetting</code>,{' '}
            <code>permissionResolve</code>) are the page-to-engine messages. Honesty notes: the
            scene loader clears when the engine reports the travel and the scene ready, not on a
            timer; the &#x201C;Where do you want to go?&#x201D; picker is left out, since no current
            sign-in path reaches it (every one lands in the lobby or on the link&#x2019;s place);
            the crash dialog does not close by itself when frames resume. Scene-lifecycle notes
            (constants from <code>rendering/bevy-explorer/source/crates</code>
            ): a broken scene shows no banner on web, the &#x201C;not responding&#x201D; countdown
            is engine-side only; a failed parcel lookup retries the next frame, with no back-off; a
            missing Bevy variant falls back to the original file, logged at debug level; imposter
            and LOD states surface only behind <code>/debug_imposters</code> and{' '}
            <code>/scene_lod_state</code>. Deliberately excluded: the editor (<code>?preview</code>,
            Create) and the debug-only launch parameters.
          </>
        )
      }}
    />
  )
}
