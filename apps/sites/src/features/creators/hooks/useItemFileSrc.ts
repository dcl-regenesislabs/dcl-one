import { useQuery } from '@tanstack/react-query'
import { BuilderServerError, fetchContent, getContentsStorageUrl, storageNeedsSigning } from '@/data/lib/creators/builder'
import type { Item } from '@/data/lib/creators/items'
import { createLimiter } from '@/data/lib/creators/limiter'
import { privateKey } from '@/data/lib/creators/queryKeys'
import { useWallet } from '../store/wallet'
import { useObjectURL } from './useObjectURL'

const readDraftFile = createLimiter(4)

function isTransient(error: Error): boolean {
  return !(error instanceof BuilderServerError) || error.status >= 500 || error.status === 429
}

/** The query of an item's stored file `hash`, read by the session `address` and kept under its account. */
export function itemFileQuery(address: string | undefined, hash: string | null | undefined, enabled: boolean) {
  return {
    queryKey: privateKey(address, 'item-file', hash),
    queryFn: ({ signal }: { signal: AbortSignal }) => readDraftFile(() => fetchContent(hash!, signal), signal),
    enabled: enabled && !!hash,
    staleTime: Infinity,
    // A dropped connection, a busy node or a rate limit is worth asking again; a refusal, a missing file or a bad
    // hash (status 0, refused before any request) is not.
    retry: (failures: number, error: Error) => failures < 2 && isTransient(error)
  }
}

/**
 * An item's stored file `hash` itself, read by the session and kept under its account.
 * @param enabled whether this caller needs the bytes; every caller of one hash shares the single read
 */
export function useItemFile(hash: string | null | undefined, enabled: boolean) {
  const address = useWallet(state => state.session?.address)
  return useQuery(itemFileQuery(address, hash, enabled))
}

/**
 * The storage URL of an item's stored file where anyone may read it there.
 * @returns the URL for a published item's file, and for any file on a Decentraland host, whose builder-server
 *   serves them all; null when only a read signed by the session can get the file, or there is no file
 */
export function publicItemFileSrc(item: Pick<Item, 'isPublished'>, hash: string | null | undefined): string | null {
  if (!hash) return null
  return item.isPublished || !storageNeedsSigning() ? getContentsStorageUrl(hash) : null
}

/**
 * Where an item's stored file `hash` shows: its public storage URL where there is one; for a draft the node keeps
 * private, an object URL of the file read by the session, revoked once it no longer shows.
 * @returns null without a file, while a draft's file loads, or when it can't be read
 */
export function useItemFileSrc(item: Pick<Item, 'isPublished'>, hash: string | null | undefined): string | null {
  const address = useWallet(state => state.session?.address)
  const publicSrc = publicItemFileSrc(item, hash)
  const needsRead = !!hash && !publicSrc
  const { data } = useItemFile(hash, needsRead && !!address)
  const objectUrl = useObjectURL(needsRead && address ? data : undefined)
  return publicSrc ?? objectUrl
}
