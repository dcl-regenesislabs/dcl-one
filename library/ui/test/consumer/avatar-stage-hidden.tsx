import { createRoot } from 'react-dom/client'
import { AvatarStage } from '../../apps/shop/preview/AvatarStage'
import '../../foundations/foundations.css'

// Two stages that haven't drawn yet: one hidden until it has, one under a cover.
const options = { urns: [], profile: 'default', type: 'avatar' as const, disableBackground: true }
const stage = (id: string, hidden: boolean) => (
  <div id={id} style={{ position: 'relative', width: 200, height: 400 }}>
    <AvatarStage
      device="lite"
      unityFlag={false}
      bevyFlag={false}
      options={options}
      hiddenUntilDrawn={hidden}
    />
  </div>
)

createRoot(document.getElementById('root')!).render(
  <>
    {stage('hidden', true)}
    {stage('covered', false)}
  </>
)
