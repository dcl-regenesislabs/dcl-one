// The one loopback test of the shared HUD code: the start-up realm rule (lib/trustedRealm.ts) and
// the scene editor's host (features/editorHost) ask the same question of a host name.

/** Whether a host name, as `URL.hostname` and `location.hostname` spell it (an IPv6 address keeps
 *  its brackets), is this machine: `localhost` itself, 127/8 and `::1`. The engine's
 *  `UrlLoopbackExt::is_loopback` (crates/common/src/util.rs). */
export function isLoopback(hostname: string): boolean {
  return hostname === 'localhost' || hostname === '[::1]' || /^127(\.\d+){3}$/.test(hostname)
}
