import { privateKey, privateDomain } from '@/data/lib/creators/queryKeys'
import { MANA_BALANCE_QUERY_KEY } from '@shop/credits/mana-balance-query'
import { useEffect, useMemo } from 'react'
import { useMutation, useQuery, useQueryClient, type Query, type QueryClient } from '@tanstack/react-query'
import { ContractName, getContract } from '@/data/lib/creators/chain/contracts'
import { errorCode, track } from '@/data/lib/creators/analytics'
import { captureError } from '@/data/lib/creators/monitoring'
import {
  deleteItem,
  fetchAllCollectionItems,
  fetchContent,
  fetchItemContents,
  fetchRarities,
  lockCollection,
  publishCollectionItems,
  fetchCollectionCuration,
  pushCollectionCuration,
  saveCollection,
  saveCollectionTOS,
  saveItem
} from '@/data/lib/creators/builder'
import { isContractDeployed, sendContractTransaction, waitForTransaction, type Session } from '@/data/lib/creators/auth'
import { isCollectionLocked, isLinkedCollection, type Collection } from '@/data/lib/creators/collections'
import { authorizePublication } from '@/data/lib/creators/credits'
import { withRehashedContents } from '@/data/lib/creators/itemFactory'
import type { Item } from '@/data/lib/creators/items'
import { buildManaApproveCall } from '@/data/lib/creators/mana'
import { useNotifications } from '@/data/lib/creators/notifications'
import {
  PublishCollectionError,
  PublishTransactionRevertedError,
  consolidatePublishedCollection,
  getMaticChainId,
  isRecentPublication,
  openFirstReviewRequest,
  publishCollection,
  syncPublishedItems,
  type PaymentMethod,
  type PublishResult
} from '@/data/lib/creators/publishCollection'
import type { PublicationFee } from '@/data/lib/creators/publishFee'
import { buildCollectionInitializeData } from '@/data/lib/creators/saveCollection'
import { useTranslation } from '@/data/lib/creators/intl'
import { postToForum } from './useForumPost'
import { storeCuration } from './useCuration'
import { isPublishSyncing, usePublishSyncStore } from '../store/publishSync'

export function useRarities(address: string | undefined) {
  return useQuery({
    queryKey: ['rarities'],
    queryFn: () => fetchRarities(address),
    enabled: !!address,
    staleTime: 60_000
  })
}

/** Approves the CollectionManager to spend `amountWei` of MANA (never unlimited) and waits until the approval is mined. */
export function useApproveMana(session: Session | null) {
  const chainId = getMaticChainId()
  return useMutation({
    mutationFn: async (amountWei: bigint) => {
      if (!session) throw new Error('Wallet disconnected')
      const spender = getContract(ContractName.CollectionManager, chainId).address
      const txHash = await sendContractTransaction(session, buildManaApproveCall(chainId, spender, amountWei))
      const mined = await waitForTransaction(chainId, txHash)
      if (!mined) throw new Error('MANA approval reverted')
    }
  })
}

export function invalidateCollectionItems(queryClient: ReturnType<typeof useQueryClient>, collectionId: string) {
  const ofCollection = (query: Query) => query.queryKey.includes(collectionId)
  // Linked collections page their items and curations server-side under their own keys.
  for (const domain of ['collection-items-all', 'collection', 'collection-preview', 'linked-items', 'item-curations']) {
    void queryClient.invalidateQueries(privateDomain(domain, ofCollection))
  }
}

export function useDeleteItem(address: string | undefined) {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: async (item: Item) => {
      if (!address) throw new Error('Wallet disconnected')
      await deleteItem(address, item.id)
      return item
    },
    onSuccess: item => {
      track('bd_item_deleted', { item_id: item.id })
      if (item.collectionId) invalidateCollectionItems(queryClient, item.collectionId)
    },
    onError: (error, item) => track('bd_item_delete_failed', { item_id: item.id, error: errorCode(error) })
  })
}

export type PublishVariables = {
  collection: Collection
  items: Item[]
  paymentMethod: PaymentMethod
  fee: PublicationFee
  email: string
}

/**
 * Runs the publish sequence for the connected wallet. On success the collection is locked in the
 * cache and the chain→server consolidation continues in the background; the caller's UI is done.
 */
export function usePublishCollection(session: Session | null) {
  const queryClient = useQueryClient()
  const chainId = getMaticChainId()
  const { t } = useTranslation()

  return useMutation({
    mutationFn: async (variables: PublishVariables): Promise<PublishResult> => {
      if (!session) throw new Error('Wallet disconnected')
      const { address } = session
      return publishCollection(
        { ...variables, address, chainId },
        {
          saveCollection: (collection, items) =>
            saveCollection(address, collection, buildCollectionInitializeData(collection, items, address)),
          fetchItems: collectionId => fetchAllCollectionItems(address, collectionId),
          rehashItem: async item => {
            const built = await withRehashedContents(item, fetchContent)
            return saveItem(address, built.item, built.blobs)
          },
          saveTOS: (collection, email) => saveCollectionTOS(address, collection, email),
          authorizePublication: params => authorizePublication(address, params),
          sendTransaction: call => sendContractTransaction(session, call),
          lockCollection: collectionId => lockCollection(address, collectionId)
        }
      )
    },
    onSuccess: ({ collection, txHash }, { collection: submitted, paymentMethod, fee }) => {
      // Legacy prop names (txHash, collectionId, usedCredits, creditsAmount) so the event lines up with
      // the same one from the old builder; `isFiat` is always false here — this app has no fiat publish.
      track('bd_publish_collection_submitted', {
        collection_id: collection.id,
        tx_hash: txHash,
        is_fiat: false,
        used_credits: paymentMethod === 'credits',
        credits_amount: paymentMethod === 'credits' ? fee.total.credits : 0,
        item_count: fee.itemCount,
        is_retry: isCollectionLocked(submitted)
      })
      const address = session?.address
      queryClient.setQueryData(privateKey(address, 'collection', collection.id), collection)
      void queryClient.invalidateQueries(privateDomain('collections'))
      void queryClient.invalidateQueries({ queryKey: privateKey(address, 'credits-balance') })
      void queryClient.invalidateQueries({ queryKey: privateKey(address, 'mana-balance') })
      // Detached on purpose: the modal closes right away and the server catches up on its own.
      usePublishSyncStore.getState().start(collection.id)
      const { contractAddress } = collection
      consolidatePublishedCollection(collection.id, txHash, {
        waitForTransaction: minedThenRefreshMana(queryClient, hash => waitForTransaction(chainId, hash)),
        isCollectionDeployed: contractAddress ? () => isContractDeployed(chainId, contractAddress) : undefined,
        publishCollectionItems: collectionId => publishCollectionItems(address!, collectionId),
        // Not awaited: the forum's retries must not hold the sync's cleanup below.
        onSynced: () => {
          void postToForum(queryClient, address!, collection, 'publish')
          void requestFirstReview(queryClient, address!, collection)
        }
      })
        .catch((error: unknown) => {
          console.error('Collection consolidation failed', error)
          const reverted = error instanceof PublishTransactionRevertedError
          if (reverted) {
            track('bd_publish_collection_reverted', {
              collection_id: collection.id,
              tx_hash: txHash,
              used_credits: paymentMethod === 'credits'
            })
          }
          // The modal is long gone: a lasting toast is the only way the creator learns the publish did not land.
          const key = reverted
            ? 'publish_collection_modal.consolidation.reverted'
            : 'publish_collection_modal.consolidation.sync_failed'
          useNotifications.getState().showToast(t(key, { name: collection.name }), {
            type: 'error',
            durationMs: CONSOLIDATION_TOAST_MS
          })
        })
        .finally(() => {
          usePublishSyncStore.getState().end(collection.id)
          invalidateCollectionItems(queryClient, collection.id)
        })
    },
    onError: (error, { collection, paymentMethod }) => {
      track('bd_publish_collection_failed', {
        collection_id: collection.id,
        is_fiat: false,
        used_credits: paymentMethod === 'credits',
        is_retry: isCollectionLocked(collection),
        error: errorCode(error)
      })
      // Every publish needs the ToS record, so a failure to write it blocks creators until someone looks.
      if (error instanceof PublishCollectionError && error.reason === 'tos_failed') {
        captureError(error.cause ?? error, { flow: 'publish', step: 'tos', collectionId: collection.id })
      }
    }
  })
}

const CONSOLIDATION_TOAST_MS = 20_000

/**
 * The publish's wait for its transaction to be mined, after which the site header's MANA balances are read again: a
 * publish paid in MANA moves them, and asking before it is mined would keep the old balance as fresh.
 */
export function minedThenRefreshMana(
  queryClient: QueryClient,
  wait: (txHash: string) => Promise<boolean>
): (txHash: string) => Promise<boolean> {
  return async txHash => {
    const mined = await wait(txHash)
    void queryClient.invalidateQueries({ queryKey: [MANA_BALANCE_QUERY_KEY] })
    return mined
  }
}

/** Opens the collection's first review request once it is published; never fails the publish. */
export async function requestFirstReview(
  queryClient: QueryClient,
  address: string,
  collection: Pick<Collection, 'id' | 'urn'>
): Promise<void> {
  if (isLinkedCollection(collection)) return
  try {
    const curation = await openFirstReviewRequest(collection.id, {
      fetchCollectionCuration: id => fetchCollectionCuration(address, id),
      pushCollectionCuration: id => pushCollectionCuration(address, id)
    })
    if (curation) storeCuration(queryClient, address, curation)
  } catch (error) {
    captureError(error, { flow: 'publish_review_request', collectionId: collection.id })
  }
}

/**
 * Recovery for a publish whose consolidation never finished (tab closed before the transaction was
 * mined): once the server reports the collection published while its items still lack token ids,
 * asks builder-server to sync them — what the legacy builder did on every collection fetch.
 */
export function useSyncPublishedItems(address: string | undefined, collection: Collection | undefined, items: Item[]) {
  const queryClient = useQueryClient()
  const collectionId = collection?.id
  const urn = collection?.urn
  const isPublished = !!collection?.isPublished
  const needsSync = useMemo(() => isPublished && items.some(item => !item.tokenId), [isPublished, items])
  const opensReview = useMemo(() => !!collection && isRecentPublication(collection), [collection])

  useEffect(() => {
    if (!address || !collectionId || !urn || !needsSync || isPublishSyncing(collectionId)) return
    usePublishSyncStore.getState().start(collectionId)
    syncPublishedItems(collectionId, { publishCollectionItems: id => publishCollectionItems(address, id) })
      .then(async () => {
        if (opensReview) await requestFirstReview(queryClient, address, { id: collectionId, urn })
      })
      .catch(error => console.error('Collection items sync failed', error))
      .finally(() => {
        usePublishSyncStore.getState().end(collectionId)
        invalidateCollectionItems(queryClient, collectionId)
      })
  }, [address, collectionId, urn, needsSync, opensReview, queryClient])
}

/**
 * Whether a locked draft's contract is already on chain: an earlier attempt landed but isn't indexed yet, so a retry
 * would only revert. Off for any other collection.
 */
export function useLockedCollectionDeployed(collection: Collection | undefined) {
  const chainId = getMaticChainId()
  const contractAddress = collection && isCollectionLocked(collection) ? collection.contractAddress : undefined
  return useQuery({
    queryKey: ['collection-deployed', chainId, contractAddress],
    queryFn: () => isContractDeployed(chainId, contractAddress!),
    enabled: !!contractAddress,
    staleTime: 30_000
  })
}

/** The files of a saved item as blobs, for the thumbnail editor; off until an item is given. */
export function useItemContents(item: Item | null) {
  return useQuery({
    queryKey: ['item-contents', item?.id, item?.updatedAt],
    queryFn: () => fetchItemContents(item!),
    enabled: item !== null,
    staleTime: Infinity
  })
}
