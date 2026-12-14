// "Why buy a NAME?" on the web Shop's NAMEs page (DCL-ONE Figma names-why-section): a centred header over four
// feature-cards, each a gradient header with an illustration popping out above it, a title and a description.

import { useId } from 'react'

import identityArt from '../assets/names/web/why-identity.webp'
import worldArt from '../assets/names/web/why-world.webp'
import inviteArt from '../assets/names/web/why-invite.webp'
import voteArt from '../assets/names/web/why-vote.webp'
import flareHeader from '../assets/names/web/why-header-flare.png'
import styles from './ShopNamesWhy.module.css'

type Feature = { key: 'flare' | 'amethyst' | 'lightRainbow' | 'rainbow'; title: string; description: string; art: string }

const FEATURES: readonly Feature[] = [
  {
    key: 'flare',
    title: 'Own your identity',
    description: 'Stand out with a unique NAME that is unmistakably yours.',
    art: identityArt
  },
  {
    key: 'amethyst',
    title: 'Unlock your own World',
    description: 'Create and customize a personal 3D space with an address like yourname.dcl.eth.',
    art: worldArt
  },
  {
    key: 'lightRainbow',
    title: 'Invite friends and earn',
    description: 'Share your referral link and earn rewards when your friends join.',
    art: inviteArt
  },
  {
    key: 'rainbow',
    title: 'Have a voice in Decentraland’s future',
    description: 'Take part in community decisions and help shape what happens next.',
    art: voteArt
  }
]

export function ShopNamesWhy() {
  const titleId = useId()
  return (
    <section className={styles.why} aria-labelledby={titleId} data-testid="names-why">
      <div className={styles.header}>
        <h2 id={titleId} className={styles.title}>
          Why buy a NAME?
        </h2>
        <p className={styles.subtitle}>
          Your NAME is your unique identity in Decentraland. It appears above your avatar, in chat, and in photos, helping
          people recognize and remember you wherever you go.
        </p>
      </div>
      <ul className={styles.cards}>
        {FEATURES.map((f) => (
          <li key={f.key} className={styles.card}>
            <span className={styles.surface} aria-hidden="true" />
            <span
              className={styles.band}
              data-header={f.key}
              aria-hidden="true"
              style={f.key === 'flare' ? { backgroundImage: `url("${flareHeader}")` } : undefined}
            />
            <div className={styles.info}>
              <h3 className={styles.cardTitle}>{f.title}</h3>
              <p className={styles.cardText}>{f.description}</p>
            </div>
            <img className={styles.art} src={f.art} alt="" loading="lazy" decoding="async" />
          </li>
        ))}
      </ul>
    </section>
  )
}
