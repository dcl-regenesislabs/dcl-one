import { createRoot } from 'react-dom/client'
import { Photo } from '../../components/Photo/Photo'
import '../../foundations/foundations.css'

const image =
  'data:image/svg+xml,%3Csvg xmlns="http://www.w3.org/2000/svg" width="16" height="9"/%3E'

createRoot(document.getElementById('root')!).render(
  <div id="photo" style={{ width: 288 }}>
    <Photo
      src={image}
      label="Open photo"
      onOpen={() => undefined}
      menu={{ label: 'Photo options', onClick: () => undefined }}
    />
  </div>
)
