/**
 * No page may frame /auth/requests: it hands this browser's signing key to an app and approves wallet requests, so a
 * page of another site that framed it could lay its own buttons over Continue or Approve (clickjacking). Nothing frames
 * it on this site either, so every frame is refused, which is stricter than /play's same-origin rule (play-framing.ts).
 */
export const NO_FRAMES = {
  "Content-Security-Policy": "frame-ancestors 'none'",
  "X-Frame-Options": "DENY",
} as const;

/**
 * The same rule in the page, for a response that lost those headers on the way: a framed document reads and posts
 * nothing. A window whose top cannot be compared counts as framed.
 */
export function isFramed(win: { top: unknown; self: unknown } = window): boolean {
  try {
    return win.top !== win.self;
  } catch {
    return true;
  }
}
