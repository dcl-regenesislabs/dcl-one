import { createRoot } from 'react-dom/client'
import { ToggleIconTextButton } from '../../components/ToggleIconTextButton/ToggleIconTextButton'
import '../../foundations/foundations.css'

const icon = <svg viewBox="0 0 16 16" />
createRoot(document.getElementById('root')!).render(
  <main style={{ padding: 16 }}>
    <ToggleIconTextButton label="Selected" icon={icon} selected />
    <ToggleIconTextButton label="Unselected" icon={icon} selected={false} />
  </main>
)
