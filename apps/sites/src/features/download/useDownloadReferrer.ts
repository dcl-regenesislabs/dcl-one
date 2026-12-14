import { useEffect, useState } from "react";

import { resolveReferrer } from "@/core/lib/referrer";

export function useDownloadReferrer(fromQuery: string | null): { referrer: string | null; ready: boolean } {
  const [state, setState] = useState({ for: fromQuery, referrer: fromQuery, ready: false });
  useEffect(
    () =>
      setState((prev) => ({
        for: fromQuery,
        referrer: resolveReferrer() ?? (prev.for === fromQuery ? prev.referrer : null),
        ready: true,
      })),
    [fromQuery],
  );
  return state.for === fromQuery ? state : { referrer: fromQuery, ready: false };
}
