// EIP-191 personal_sign with an ephemeral identity's private key: the signature the engine's
// wallet would make with the same key (deterministic RFC 6979, low-s, r || s || v with v = 27/28).
import { secp256k1 } from '@noble/curves/secp256k1.js'
import { keccak_256 } from '@noble/hashes/sha3.js'
import { bytesToHex, hexToBytes, utf8ToBytes } from '@noble/hashes/utils.js'

function personalHash(message: string): Uint8Array {
  const body = utf8ToBytes(message)
  const prefix = utf8ToBytes(`\x19Ethereum Signed Message:\n${body.length}`)
  const prefixed = new Uint8Array(prefix.length + body.length)
  prefixed.set(prefix)
  prefixed.set(body, prefix.length)
  return keccak_256(prefixed)
}

export function personalSign(privateKeyHex: string, message: string): string {
  const key = hexToBytes(privateKeyHex.trim().replace(/^0x/, ''))
  const bytes = secp256k1.sign(personalHash(message), key, { prehash: false, format: 'recovered' })
  const sig = secp256k1.Signature.fromBytes(bytes, 'recovered')
  const out = new Uint8Array(65)
  out.set(sig.toBytes('compact'))
  out[64] = 27 + (sig.recovery ?? 0)
  return '0x' + bytesToHex(out)
}

/**
 * The address a personal_sign signature over `message` recovers to, in lower case: what a verifier
 * (the catalyst, the engine) takes the signer to be. Null for anything that is no 65-byte
 * signature, such as a contract wallet's. `v` is 27/28, or the bare 0/1 some wallets answer.
 */
export function personalSigner(message: string, signature: string): string | null {
  try {
    const bytes = hexToBytes(signature.trim().replace(/^0x/, ''))
    if (bytes.length !== 65) return null
    const v = bytes[64] as number
    const sig = secp256k1.Signature.fromBytes(bytes.slice(0, 64), 'compact').addRecoveryBit(v >= 27 ? v - 27 : v)
    const publicKey = sig.recoverPublicKey(personalHash(message)).toBytes(false)
    return `0x${bytesToHex(keccak_256(publicKey.slice(1)).slice(-20))}`
  } catch {
    return null
  }
}
