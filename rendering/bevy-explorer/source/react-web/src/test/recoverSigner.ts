// The address a personal_sign signature over `message` recovers to, in lower case: what a verifier
// (the catalyst, the engine) takes the signer to be.
import { personalSigner } from '@explorer-core/shell/sign'

export function recoverSigner(message: string, signature: string): string {
  const signer = personalSigner(message, signature)
  if (signer == null) throw new Error('not a personal_sign signature')
  return signer
}
