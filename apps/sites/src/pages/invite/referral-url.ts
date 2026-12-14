/**
 * Invite join link: sign-in carrying the referrer to `/download`, or directly to `/download` when
 * `dapps-invite-direct-download` is enabled on desktop.
 */
export function referralUrl(referrer: string, { directDownload = false }: { directDownload?: boolean } = {}): string {
  const download = referrer ? `/download?${new URLSearchParams({ referrer })}` : "/download";
  if (directDownload) return download;
  return `/auth/login?${new URLSearchParams({ ...(referrer && { referrer }), redirectTo: download })}`;
}
