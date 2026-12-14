import { createRoot } from 'react-dom/client'
import { CatchTheVibe } from '../../apps/sites/home/CatchTheVibe'
import poster from '../../apps/sites/assets/catch_the_vibe/alan.webp'
import video from '../../apps/sites/assets/catch_the_vibe/alan.mp4'
import '../../foundations/foundations.css'

const clips = ['A', 'B', 'C'].map((name) => ({
  id: name,
  creator: { name },
  image: poster,
  video
}))

createRoot(document.getElementById('root')!).render(
  <CatchTheVibe
    title="Catch the Vibe"
    items={clips}
    labels={{
      play: 'Play',
      pause: 'Pause',
      mute: 'Mute',
      unmute: 'Unmute',
      seek: 'Seek video',
      loading: 'Loading video'
    }}
    carouselLabels={{
      previous: 'Previous',
      next: 'Next',
      goTo: (slide) => `Go to slide ${slide}`,
      position: (slide, total) => `${slide} of ${total}`
    }}
  />
)
