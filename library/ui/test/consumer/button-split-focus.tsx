import { createRoot } from 'react-dom/client'
import { ButtonSplit } from '@dcl/one-ui'
import '@dcl/one-ui/foundations.css'

createRoot(document.getElementById('root')!).render(
  <main style={{ padding: 24 }}>
    <ButtonSplit label="Save" menuLabel="More actions" items={[{ label: 'Save as draft' }]} />
  </main>
)
