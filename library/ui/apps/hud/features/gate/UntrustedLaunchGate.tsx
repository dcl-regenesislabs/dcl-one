// Interstitial for a link that carries an infrastructure-pointing parameter (lib/launchGate.ts
// decides which, and supplies the per-param copy): its own super-user scene (`?systemScene=` — see
// lib/systemScene.ts for why that is worth stopping on) and/or its own backend deployment
// (`?baseDomain=` — see lib/baseDomain.ts).
//
// Not dismissible: ModalShell is scrimless (its host owns the overlay, Escape and focus — see
// design/Modal.tsx), so this gate draws its own inert full-screen layer and `closeButton={false}`
// drops the X — no dismiss affordance exists. It renders INSTEAD of the app (App.tsx returns it
// before EngineHost mounts, so no engine boots and no scene loads while it is up), so there is
// nothing behind it to dismiss to.
//
// Continuing is behind ADVANCED because the safe choice has to be the easy one — the user arrives
// here having already clicked something the attacker gave them.
//
// Also behind Advanced, and off until the player ticks it: stop asking about the exact values
// shown (lib/launchAllowed.ts). It covers only the rows the host lets the gate remember
// (`canRemember`), each as the value on screen, so another value of the same parameter asks again.
// Settings lists what is remembered and forgets it.

import { useId, useState } from 'react'
import { ModalShell } from '../../design'
import styles from './UntrustedLaunchGate.module.css'
import type { UntrustedParam } from '@explorer-core/hostContract'
import { allowLaunchValues, canRememberLaunchValue } from '@explorer-core/lib/launchAllowed'
import { exitApplication } from './exitApplication'
import { Button, CheckboxLabel, DclLogo } from '@dcl/one-ui'

const TITLE = 'This Launch Link Is Not Trusted'

/** The option's label: it names every row it covers, so a row it leaves out is seen to be left out. */
function rememberLabel(names: string[]): string {
  return names.length === 1 ? `Always allow this exact ${names[0]} on this device` : `Always allow these exact values on this device: ${names.join(', ')}`
}

export function UntrustedLaunchGate({
  params,
  onProceed
}: {
  params: UntrustedParam[]
  onProceed: () => void
}): React.JSX.Element {
  const [advanced, setAdvanced] = useState(false)
  const [remember, setRemember] = useState(false)
  const noteId = useId()
  const rememberable = params.filter(canRememberLaunchValue)
  const these = rememberable.length > 1 ? 'these values' : 'this value'
  const proceed = (): void => {
    if (remember) allowLaunchValues(rememberable)
    onProceed()
  }

  return (
    <div className={styles.layer}>
      <ModalShell
        role="alertdialog"
        ariaLabel={TITLE}
        width={560}
        closeButton={false}
        header={
          <div className={styles.head}>
            <DclLogo size={72} />
            <h2 className={styles.title}>{TITLE}</h2>
          </div>
        }
        actionsDirection="column"
        actions={
          <>
            {/* autoFocus lands focus on the safe action rather than whatever the browser picks. */}
            <Button appearance="hud" autoFocus variant="primary" className={styles.exit} onClick={exitApplication}>
              Exit Application
            </Button>
            {advanced ? (
              <div className={styles.advanced}>
                <p className={styles.advancedNote}>
                  {remember
                    ? `Continuing hands this address full control of your session, now and each time a later link carries exactly ${these}.`
                    : 'Continuing hands this address full control of your session for as long as this tab is open.'}{' '}
                  Only do this if you recognise it as your own.
                </p>
                {rememberable.length > 0 && (
                  <div className={styles.remember}>
                    <CheckboxLabel
                      appearance="hud"
                      label={rememberLabel(rememberable.map((p) => p.name))}
                      checked={remember}
                      onCheckedChange={setRemember}
                      aria-describedby={noteId}
                    />
                    <p id={noteId} className={styles.rememberNote}>
                      The next link with exactly {these} will not stop here. Any other value still will. Settings can
                      forget it.
                    </p>
                  </div>
                )}
                <Button appearance="hud" variant="ghost" className={styles.proceed} onClick={proceed}>
                  Continue anyway
                </Button>
              </div>
            ) : (
              <Button appearance="hud" variant="secondary" onClick={() => setAdvanced(true)}>
                Advanced
              </Button>
            )}
          </>
        }
      >
        <p className={styles.lead}>Someone may be trying to change how your Explorer behaves.</p>
        <p className={styles.lead}>
          This link carries {params.length > 1 ? 'parameters' : 'a parameter'} the Explorer does not accept
          from links:
        </p>

        <dl className={styles.params}>
          {params.map((p) => (
            <div key={p.name}>
              <dt>
                {p.name} = <span className={styles.paramValue}>{p.value}</span>
              </dt>
              <dd className={styles.paramDesc}>{p.warning}</dd>
            </div>
          ))}
        </dl>

        <p className={styles.lead}>Unless you built this link yourself, the safe choice is to exit.</p>
      </ModalShell>
    </div>
  )
}
