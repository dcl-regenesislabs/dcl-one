import { Stepper } from '@dcl/one-ui'
import { useTranslation } from '@/data/lib/creators/intl'

type Props = {
  /** 1-based current step. */
  current: number
  total: number
  labels?: string[]
  testId?: string
}

export function StepIndicator({ current, total, labels, testId = 'steps' }: Props) {
  const { t } = useTranslation()
  const label = t('step_indicator.label', { step: current, total })
  const currentLabel = labels?.[current - 1]
  return (
    <Stepper
      steps={Array.from({ length: total }, (_, index) => labels?.[index] ?? null)}
      current={current}
      label={label}
      summary={currentLabel ? `${label} · ${currentLabel}` : label}
      testId={testId}
    />
  )
}
