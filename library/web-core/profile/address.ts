const ADDRESS_RE = /^0x[0-9a-f]{40}$/i;

export function asAddress(raw: unknown): string | null {
  if (typeof raw !== "string") return null;
  const s = raw.trim();
  return ADDRESS_RE.test(s) ? s.toLowerCase() : null;
}
