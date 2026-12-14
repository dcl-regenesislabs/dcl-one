import { useCallback, useMemo } from 'react'
import { useQueries, type UseQueryResult } from '@tanstack/react-query'
import type { Item } from '@/data/lib/creators/items'
import { isPrivateDraft } from '@/data/lib/creators/preview'
import { useWallet } from '../store/wallet'
import { itemFileQuery } from './useItemFileSrc'

export type DraftPreviewFiles = {
  /** The model files keyed by path, once every one has been read. */
  files: Record<string, Blob> | undefined
  isPending: boolean
  isError: boolean
}

type Read = { itemId: string; path: string; hash: string | undefined }

const PENDING: DraftPreviewFiles = { files: undefined, isPending: true, isError: false }
const FAILED: DraftPreviewFiles = { files: undefined, isPending: false, isError: true }

function combine(reads: Read[], hashes: string[], results: UseQueryResult<Blob>[]): Record<string, DraftPreviewFiles> {
  const byHash = new Map(hashes.map((hash, i) => [hash, results[i]]))
  const byItem: Record<string, DraftPreviewFiles> = {}
  for (const itemId of new Set(reads.map(read => read.itemId))) {
    const own = reads.filter(read => read.itemId === itemId)
    const result = (read: Read) => (read.hash ? byHash.get(read.hash) : undefined)
    // A path without a stored file can't be drawn from memory, nor from storage.
    if (own.some(read => !result(read) || result(read)!.isError)) byItem[itemId] = FAILED
    else if (own.some(read => !result(read)!.isSuccess)) byItem[itemId] = PENDING
    else {
      const files = Object.fromEntries(own.map(read => [read.path, result(read)!.data!]))
      byItem[itemId] = { files, isPending: false, isError: false }
    }
  }
  return byItem
}

/**
 * The model files of each private draft among `items` for the avatar's `bodyShape`, read signed by the session for
 * the preview to load from memory: the preview's own requests are unsigned. Each file shares its read and cache entry
 * with the draft's thumbnails (`useItemFile`), and a hash shared by several drafts is read once.
 * @returns the reads by item id; none for a published item, or on a host whose storage serves every file to anyone
 */
export function useDraftPreviewFiles(items: Item[], bodyShape: string): Record<string, DraftPreviewFiles> {
  const address = useWallet(state => state.session?.address)
  const reads: Read[] = items.filter(isPrivateDraft).flatMap(item => {
    const drawn = item.data.representations.filter(representation => representation.bodyShapes.includes(bodyShape))
    return [...new Set(drawn.flatMap(representation => representation.contents))].map(path => ({
      itemId: item.id,
      path,
      hash: item.contents[path]
    }))
  })
  const readsKey = JSON.stringify(reads)
  // Keyed by content, so the same reads keep the same arrays across renders.
  const stableReads = useMemo(() => reads, [readsKey])
  const hashes = useMemo(() => [...new Set(stableReads.flatMap(read => (read.hash ? [read.hash] : [])))], [stableReads])
  // A stable combine keeps the same files objects while no read changes, so the preview isn't sent them again.
  const combineFiles = useCallback(
    (results: UseQueryResult<Blob>[]) => combine(stableReads, hashes, results),
    [stableReads, hashes]
  )
  return useQueries({
    queries: hashes.map(hash => itemFileQuery(address, hash, !!address)),
    combine: combineFiles
  })
}
