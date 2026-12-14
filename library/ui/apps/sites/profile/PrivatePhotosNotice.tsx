import { Button } from '../../../index'

/** The public gallery stays visible if the signed read for private photos fails. */
export function PrivatePhotosNotice({ onRetry }: { onRetry: () => void }) {
  return (
    <span role="status">
      Your private photos could not be loaded.{' '}
      <Button variant="text" size="sm" onClick={onRetry}>
        Try again
      </Button>
    </span>
  )
}
