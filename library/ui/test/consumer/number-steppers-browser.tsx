import { createRoot } from 'react-dom/client'
import { InputExplorerNames, InputWebCreatorTools } from '@dcl/one-ui'
import '@dcl/one-ui/foundations.css'

// Each field once with the browser's number arrows and once with `steppers={false}`.
createRoot(document.getElementById('root')!).render(
  <main style={{ display: 'flex', flexDirection: 'column', gap: 16, padding: 16, width: 320 }}>
    <InputWebCreatorTools label="Amount" aria-label="web arrows" type="number" defaultValue="5" />
    <InputWebCreatorTools
      label="Amount"
      aria-label="web no arrows"
      type="number"
      defaultValue="5"
      steppers={false}
    />
    <InputExplorerNames
      label="Amount"
      aria-label="explorer arrows"
      type="number"
      defaultValue="5"
    />
    <InputExplorerNames
      label="Amount"
      aria-label="explorer no arrows"
      type="number"
      defaultValue="5"
      steppers={false}
    />
  </main>
)
