// The buttons on a pending request's, invite's or ban's row in the community card's Members sections:
// ACCEPT and REJECT on a join request, CANCEL on an invite sent, UNBAN on a banned member. Disabled
// while the row's own answer runs. The Communities page's Requests Received cards draw their own.

import type { CommunityMemberSection } from '@explorer-core/engine/protocol'
import { Button } from '@dcl/one-ui'

export type RequestAnswer = 'accepted' | 'rejected' | 'cancelled'

/** The community card's own look: the shared Button at its caller-sized `bare` size, drawn by these
 *  classes (`accept` the ruby plate, `quiet` the faint one). Its join requests read REJECT, ACCEPT. */
export interface RequestRowLook {
  accept: string
  quiet: string
}

export function RequestRowActions({
  section,
  busy,
  onAnswer,
  onUnban,
  look
}: {
  section: CommunityMemberSection
  busy: boolean
  onAnswer: (intention: RequestAnswer) => void
  onUnban?: () => void
  look?: RequestRowLook
}): React.JSX.Element {
  if (look != null) {
    const quiet = (label: string, onClick?: () => void): React.JSX.Element => (
      <Button appearance="hud" size="bare" variant="clear" className={look.quiet} disabled={busy} onClick={onClick}>{label}</Button>
    )
    if (section === 'requests') {
      return (
        <>
          {quiet('REJECT', () => onAnswer('rejected'))}
          <Button appearance="hud" size="bare" variant="clear" className={look.accept} disabled={busy} onClick={() => onAnswer('accepted')}>ACCEPT</Button>
        </>
      )
    }
    if (section === 'invites') return quiet('CANCEL', () => onAnswer('cancelled'))
    return quiet('UNBAN', onUnban)
  }
  if (section === 'requests') {
    return (
      <>
        <Button appearance="hud" size="sm" disabled={busy} onClick={() => onAnswer('accepted')}>ACCEPT</Button>
        <Button appearance="hud" size="sm" variant="secondary" disabled={busy} onClick={() => onAnswer('rejected')}>REJECT</Button>
      </>
    )
  }
  if (section === 'invites') {
    return <Button appearance="hud" size="sm" variant="secondary" disabled={busy} onClick={() => onAnswer('cancelled')}>CANCEL</Button>
  }
  return <Button appearance="hud" size="sm" variant="secondary" disabled={busy} onClick={onUnban}>UNBAN</Button>
}
