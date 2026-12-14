import type { ReactNode } from 'react'
import { GeneralCheck } from '../../foundations/icons/general'
import styles from './Stepper.module.css'

export type StepState = 'done' | 'current' | 'todo'

export function StepIndicator({
  number,
  state,
  testId
}: {
  number: number
  state: StepState
  testId?: string
}) {
  return (
    <span className={styles.indicator} data-state={state} data-testid={testId}>
      {state === 'done' ? <GeneralCheck size={20} aria-hidden="true" /> : null}
      <span className={state === 'done' ? styles.visuallyHidden : undefined}>{number}</span>
    </span>
  )
}

export function StepConnector({ reached = false }: { reached?: boolean }) {
  return <span className={styles.connector} data-reached={reached || undefined} aria-hidden="true" />
}

export type StepProps = {
  number: number
  state: StepState
  label?: ReactNode
  connector?: boolean
  testId?: string
}

export function Step({ number, state, label, connector = false, testId }: StepProps) {
  return (
    <li className={styles.step} aria-current={state === 'current' ? 'step' : undefined}>
      <StepIndicator number={number} state={state} testId={testId} />
      {label != null && <span className={styles.label}>{label}</span>}
      {connector && <StepConnector reached={state === 'done'} />}
    </li>
  )
}

export type StepperProps = {
  /** One item per step; pass null for a numbered step with no visible label. */
  steps: readonly ReactNode[]
  /** The current step, numbered from one. */
  current: number
  label: string
  /** Compact description. The caller supplies localized progress and optionally the current label. */
  summary?: ReactNode
  testId?: string
}

export function Stepper({ steps, current, label, summary, testId }: StepperProps) {
  return (
    <div className={styles.root}>
      <ol className={styles.steps} aria-label={label} data-testid={testId}>
        {steps.map((step, index) => {
          const number = index + 1
          const state = number < current ? 'done' : number === current ? 'current' : 'todo'
          return (
            <Step
              key={number}
              number={number}
              state={state}
              label={step}
              connector={number < steps.length}
              testId={testId ? `${testId}-${number}` : undefined}
            />
          )
        })}
      </ol>
      {summary != null && <p className={styles.summary} aria-hidden="true">{summary}</p>}
    </div>
  )
}
