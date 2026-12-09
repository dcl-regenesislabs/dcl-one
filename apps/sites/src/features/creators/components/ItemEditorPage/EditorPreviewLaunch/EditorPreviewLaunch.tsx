import { useState } from 'react'
import { JumpInIcon } from '../../Icons'
import { useTranslation } from '@/data/lib/creators/intl'
import { track } from '@/data/lib/creators/analytics'
import { previewCollection } from '@/data/lib/creators/explorer'
import { FeatureFlag } from '@/data/lib/creators/featureFlags'
import { useFeatureFlag } from '../../../hooks/useFeatureFlag'
import styles from './EditorPreviewLaunch.module.css'
import { Button } from '../../Button'

type Props = {
  collectionId: string
  itemCount: number
  /** A curator reviewing the collection; their launches are tracked apart from the creators'. */
  reviewing: boolean
}

/** Preview in World from the editor's preview bar, for creators editing and curators reviewing alike. */
export function EditorPreviewLaunch({ collectionId, itemCount, reviewing }: Props) {
  const { t } = useTranslation()
  const [isLaunching, setLaunching] = useState(false)
  // Until the flag answers, the deep link: the flag reader fails closed.
  const target = useFeatureFlag(FeatureFlag.PREVIEW_IN_WORLD_WEB).enabled ? 'web' : 'desktop'

  return (
    <Button
      className={styles.launch}
      type="button"
      variant="dark"
      disabled={itemCount === 0}
      loading={isLaunching}
      data-testid="editor-preview"
      onClick={() => {
        // Only the deep link waits to see whether a client took over; a new tab opens at once.
        if (target === 'desktop') setLaunching(true)
        void previewCollection(collectionId, target)
          .then(launched =>
            reviewing
              ? track('bd_review_preview_in_world_opened', {
                  collection_id: collectionId,
                  item_count: itemCount,
                  launched,
                  target
                })
              : track('bd_preview_in_world_opened', {
                  collection_id: collectionId,
                  item_count: itemCount,
                  launched,
                  target,
                  trigger: 'editor'
                })
          )
          .finally(() => setLaunching(false))
      }}
    >
      {t('preview_collection_button.label')}
      <JumpInIcon />
    </Button>
  )
}
