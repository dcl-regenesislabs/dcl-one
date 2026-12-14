// What the sign-in screens say when the shell's own wallet sign-in came to nothing. The shell signs
// in with the browser wallet where its origin has no sign-in page (@explorer-core/shell/walletLogin).
import type { WalletLoginErrorCode } from '@explorer-core/shell/walletLogin'

export const WALLET_LOGIN_ERROR: Record<WalletLoginErrorCode, string> = {
  'no-wallet': 'That wallet was not found in this browser. Install its extension and try again.',
  declined: 'The wallet request was declined.',
  unanswered: 'The wallet did not answer. Open it and try again.',
  unsupported: 'This sign-in option is not available on this page. Use MetaMask or Coinbase instead.',
  failed: 'Could not sign in with the wallet. Try again in a moment.'
}

/** The shell's code as this page knows it (`failed` for one it does not), with what to say. */
export function walletLoginFailure(code: unknown): { code: WalletLoginErrorCode; message: string } {
  const known = typeof code === 'string' && Object.hasOwn(WALLET_LOGIN_ERROR, code) ? (code as WalletLoginErrorCode) : 'failed'
  return { code: known, message: WALLET_LOGIN_ERROR[known] }
}
