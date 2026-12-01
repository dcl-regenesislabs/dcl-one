// The sign-in screens' corner: Exit, mute the music,
// help, and the build.
import { Icon } from '../../design'
import { bugReportUrl } from '@explorer-core/lib/bugReport'
import { track } from '@explorer-core/lib/analytics'
import { BUILD_VERSION, isNativeHud } from '@hud-host'
import { useSession } from '../session/SessionContext'
import { exitApplication } from '../gate/exitApplication'
import exitIcon from '../../assets/startup/exit.png'
import audioOn from '../../assets/startup/audio-on.png'
import audioOff from '../../assets/startup/audio-off.png'
import type { LoginMusic } from './useLoginMusic'
import styles from './StartupFooter.module.css'
import { Button, MaskIcon } from '@dcl/one-ui'

export function StartupFooter({ music }: { music: LoginMusic }): React.JSX.Element {
  const session = useSession()
  const native = isNativeHud()
  const openHelp = (): void => {
    const options = session.login.authenticated ? undefined : { preAuth: true } as const
    if (native) session.nav('support', options)
    else {
      track('open_support', {}, options)
      window.open(bugReportUrl(), '_blank', 'noopener')
    }
  }
  return (
    <footer className={styles.footer}>
      <div className={styles.buttons}>
        <Button appearance="hud" size="bare" variant="tint" className={`${styles.button} ${styles.exit}`} onClick={exitApplication}>
          <MaskIcon src={exitIcon} size={24} />
          Exit
        </Button>
        <Button appearance="hud"
          size="bare"
          variant="tint"
          className={styles.button}
          aria-label={music.muted ? 'Unmute music' : 'Mute music'}
          aria-pressed={music.muted}
          onClick={music.toggleMute}
        >
          <MaskIcon src={music.muted ? audioOff : audioOn} size={24} />
        </Button>
        <Button appearance="hud" size="bare" variant="tint" className={styles.button} aria-label="Help" onClick={openHelp}>
          <Icon name="help" size={24} />
        </Button>
      </div>
      {BUILD_VERSION != null && <p className={styles.version}>{BUILD_VERSION}</p>}
    </footer>
  )
}
