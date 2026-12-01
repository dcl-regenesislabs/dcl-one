import { createRoot } from 'react-dom/client'
import { FieldError, InputExplorerNames, InputWebCreatorTools, WebTextarea } from '@dcl/one-ui'
import '../../foundations/foundations.css'

// At 390px the 64px gutters leave a 262px column, the report form card's at that width.
const column = { display: 'grid', gap: 24, paddingInline: 64 } as const
// A page type unlike the fields' own, as the report page sets, which a standalone error must not take.
const pageType = {
  font: '12px/1.66 Helvetica, Arial, sans-serif',
  letterSpacing: '0.4px',
  color: 'rgb(240, 240, 240)'
} as const

function Fixture() {
  return (
    <main
      style={{
        display: 'grid',
        gap: 24,
        paddingBlock: 24,
        background: 'var(--dcl-neutrals-shadow)',
        color: 'var(--dcl-neutrals-snow)'
      }}
    >
      <div style={column}>
        <div data-case="web-one">
          <InputWebCreatorTools label="Reason" error="Please choose a reason" />
        </div>
        <div data-case="web-wrap">
          <WebTextarea
            label="Description"
            error="Please include a description of your report"
            rows={2}
          />
        </div>
        <div data-case="explorer-one">
          <InputExplorerNames label="Name" error="Name taken" />
        </div>
        <div data-case="explorer-wrap">
          <InputExplorerNames
            label="Name"
            error="This name is already claimed by another player in this world"
          />
        </div>
      </div>
      <div style={{ ...column, ...pageType }}>
        <div data-case="standalone-web">
          <FieldError id="evidence-error">Please upload the evidence of your issue</FieldError>
        </div>
        <div data-case="standalone-explorer">
          <FieldError surface="explorer">
            This name is already claimed by another player in this world
          </FieldError>
        </div>
        <div data-case="standalone-empty">
          <FieldError>{''}</FieldError>
          <FieldError>{'   '}</FieldError>
          <FieldError />
        </div>
      </div>
    </main>
  )
}

createRoot(document.getElementById('root')!).render(<Fixture />)
