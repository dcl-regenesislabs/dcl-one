// Which rows the launch gate asks about: the entry url's untrusted params and, once the server
// list has not vouched for it, its realm, less the exact values the player said to always allow
// (lib/launchAllowed.ts).
import type { UntrustedParam } from '@explorer-core/hostContract'

export type RealmTrust = 'checking' | 'trusted' | 'untrusted'

export interface LaunchQuestions {
  /** The server list has not answered about a realm that is still in question: nothing boots and
   *  nothing is asked yet, so the gate lists every row at once. */
  checking: boolean
  /** The rows to ask about. Empty: the launch goes on. */
  rows: UntrustedParam[]
}

export function launchQuestions(
  params: readonly UntrustedParam[],
  realm: UntrustedParam | null,
  realmTrust: RealmTrust,
  allowed: (param: UntrustedParam) => boolean
): LaunchQuestions {
  const rows = params.filter((param) => !allowed(param))
  // an allowed realm needs no answer from the server list
  if (realm == null || realmTrust === 'trusted' || allowed(realm)) return { checking: false, rows }
  return realmTrust === 'checking' ? { checking: true, rows: [] } : { checking: false, rows: [...rows, realm] }
}
