import { useCallback, useEffect, useRef, useState } from 'react'
import { EditorPause, EditorPlay, GeneralAudioOff, GeneralAudioOn } from '../../foundations/icons'
import { ProfilePic } from '../ProfilePic/ProfilePic'
import { Slider } from '../Slider/Slider'
import { Spinner } from '../Spinner/Spinner'
import styles from './VideoCard.module.css'

export type VideoCardItem = {
  id: string
  /** The poster, shown until the clip plays. */
  image: string
  video: string
  creator: { name: string; href?: string; avatarUrl?: string }
  /** Figma's creator-info: a short line about the creator at the end of the footer. Left out when absent. */
  info?: string
}

export type VideoCardLabels = {
  play: string
  pause: string
  mute: string
  unmute: string
  seek: string
  loading: string
}

export type VideoCardProps = {
  item: VideoCardItem
  labels: VideoCardLabels
  /** The element the card renders as: `li` in a list of cards, `div` in a carousel slide. */
  as?: 'li' | 'div'
  /** False keeps the clip unloaded and stopped, for a card that is off screen or in the layout not shown. */
  enabled?: boolean
  /** The avatar shown when the creator has none. */
  fallbackAvatar?: string
  /**
   * Whether hovering with a desktop mouse previews the clip, muted. Defaults to `true`; a carousel slide passes
   * `false`, since a slide moves under a resting pointer and playback there is a tap.
   */
  hoverPreview?: boolean
}

type Playback = 'default' | 'loading' | 'playing' | 'paused'

/** A mouse that hovers, without reduced motion: hovering previews the clip, muted. */
const HOVER_PREVIEW = '(hover: hover) and (pointer: fine) and (prefers-reduced-motion: no-preference)'

function timeLabel(seconds: number) {
  const whole = Math.floor(seconds)
  return `${Math.floor(whole / 60)}:${String(whole % 60).padStart(2, '0')}`
}

/**
 * Figma's video-card: a looping clip that plays inside the card, with a scrubber, the time and a sound toggle while
 * it plays or is paused. On a desktop mouse, hovering plays it muted (an owner decision over Figma's "never
 * autoplays"); a press plays it with sound, and on touch only a tap plays it.
 */
export function VideoCard({
  item,
  labels,
  as: Root = 'li',
  enabled = true,
  fallbackAvatar,
  hoverPreview = true
}: VideoCardProps) {
  const video = useRef<HTMLVideoElement>(null)
  const playRequest = useRef(0)
  const wanted = useRef(false)
  const hasPlayed = useRef(false)
  // True while the clip plays as a hover preview the viewer has not taken over (click, sound or seek).
  const preview = useRef(false)
  const [previewing, setPreviewingState] = useState(false)
  const setPreview = useCallback((on: boolean) => {
    preview.current = on
    setPreviewingState(on)
  }, [])
  const controlsBar = useRef<HTMLDivElement>(null)
  const [state, setState] = useState<Playback>('default')
  const [muted, setMuted] = useState(true)
  const [duration, setDuration] = useState(0)
  const [position, setPosition] = useState(0)
  const active = state === 'playing' || state === 'loading'

  const stop = useCallback(() => {
    setPreview(false)
    ++playRequest.current
    wanted.current = false
    hasPlayed.current = false
    const media = video.current
    if (media) {
      media.pause()
      media.currentTime = 0
      media.muted = true
    }
    setMuted(true)
    setState('default')
    setPosition(0)
  }, [setPreview])

  useEffect(() => {
    if (!enabled) stop()
  }, [enabled, stop])

  useEffect(() => {
    const media = video.current
    if (!media) return
    const metadata = () => setDuration(Number.isFinite(media.duration) && media.duration > 0 ? media.duration : 0)
    metadata()
    media.addEventListener('durationchange', metadata)
    media.addEventListener('loadedmetadata', metadata)
    const observer =
      typeof IntersectionObserver === 'undefined'
        ? undefined
        : new IntersectionObserver(
            ([entry]) => {
              if (entry && !entry.isIntersecting && wanted.current) stop()
            },
            { threshold: 0.3 }
          )
    observer?.observe(media)
    return () => {
      observer?.disconnect()
      media.removeEventListener('durationchange', metadata)
      media.removeEventListener('loadedmetadata', metadata)
      ++playRequest.current
      wanted.current = false
      media.pause()
    }
  }, [stop])

  const play = async (withSound: boolean) => {
    const media = video.current
    if (!media || !enabled) return
    const intent = ++playRequest.current
    wanted.current = true
    media.muted = !withSound
    setMuted(media.muted)
    setState('loading')
    try {
      try {
        await media.play()
      } catch (error) {
        if (intent !== playRequest.current) return
        if (
          media.muted ||
          typeof error !== 'object' ||
          error === null ||
          !('name' in error) ||
          error.name !== 'NotAllowedError'
        )
          throw error
        // The browser refused sound without a gesture it trusts: play muted instead.
        media.muted = true
        setMuted(true)
        await media.play()
      }
      if (intent === playRequest.current) {
        hasPlayed.current = true
        setState('playing')
      }
    } catch {
      if (intent === playRequest.current) stop()
    }
  }

  const toggle = () => {
    const media = video.current
    if (!media || !enabled) return
    if (preview.current) {
      // A press on a hover preview takes it over: it keeps playing, now with sound.
      setPreview(false)
      media.muted = false
      setMuted(false)
      return
    }
    if (wanted.current) {
      ++playRequest.current
      wanted.current = false
      media.pause()
      setState(hasPlayed.current ? 'paused' : 'default')
      return
    }
    // A press starts the clip with sound; a resume keeps the volume the viewer chose.
    void play(state === 'paused' ? !muted : true)
  }

  // Desktop hover previews the clip muted; leaving the card ends a preview the viewer did not take over.
  const startPreview = () => {
    if (!hoverPreview || !enabled || wanted.current || state !== 'default') return
    if (typeof window.matchMedia !== 'function' || !window.matchMedia(HOVER_PREVIEW).matches) return
    setPreview(true)
    void play(false)
  }
  const endPreview = () => {
    // A control of the bar holding the keyboard focus keeps the preview: stopping unmounts the bar, and the focus
    // would fall to the page. The surface and the creator link stay mounted, so they do not keep it.
    if (preview.current && !controlsBar.current?.contains(document.activeElement)) {
      stop()
    }
  }

  const toggleMute = () => {
    const media = video.current
    if (!media) return
    setPreview(false)
    media.muted = !media.muted
    setMuted(media.muted)
  }

  const seek = (time: number) => {
    const media = video.current
    if (!media || !duration || !Number.isFinite(time)) return
    setPreview(false)
    media.currentTime = time
    setPosition(time)
  }

  // A seek can make a started clip wait for data: its controls stay, so the focused scrubber keeps the focus.
  const controls = state === 'playing' || state === 'paused' || (state === 'loading' && hasPlayed.current)
  const clock = `${timeLabel(position)} / ${timeLabel(duration)}`
  const AudioIcon = muted ? GeneralAudioOff : GeneralAudioOn
  return (
    <Root
      className={styles.root}
      data-state={state}
      data-playing={active}
      onPointerEnter={(event) => {
        // A drag that ends over the next clip (a carousel swipe) does not preview it.
        if (event.pointerType === 'mouse' && event.buttons === 0) startPreview()
      }}
      onPointerLeave={(event) => {
        if (event.pointerType === 'mouse') endPreview()
      }}
    >
      <div className={styles.media}>
        <img className={styles.poster} data-video-card-poster="" src={item.image} alt="" loading="lazy" width={680} height={383} />
        <video
          ref={video}
          className={styles.video}
          src={(enabled && item.video) || undefined}
          muted
          playsInline
          loop
          preload={enabled ? 'metadata' : 'none'}
          aria-hidden="true"
          onWaiting={() => {
            if (wanted.current) setState('loading')
          }}
          onPlaying={() => {
            if (wanted.current) {
              hasPlayed.current = true
              setState('playing')
            }
          }}
          onTimeUpdate={(event) => {
            const time = event.currentTarget.currentTime
            if (Number.isFinite(time)) setPosition(time)
          }}
          onError={() => {
            if (enabled && state !== 'default') stop()
          }}
        />
        {/* The whole clip is the play and pause button; the centre mark is its visible face. */}
        <button
          type="button"
          className={styles.surface}
          data-carousel-swipe=""
          // A hover preview is not the viewer's playback: a press takes it over with sound, so it reads as Play.
          aria-pressed={active && !previewing}
          aria-busy={state === 'loading' || undefined}
          aria-label={`${active && !previewing ? labels.pause : labels.play}: ${item.creator.name}`}
          onClick={toggle}
        >
          {state === 'loading' ? (
            <Spinner className={styles.spinner} variant="dark" label={labels.loading} />
          ) : state !== 'playing' ? (
            <span className={styles.playButton} aria-hidden="true">
              <EditorPlay size={32} />
            </span>
          ) : null}
        </button>
        {state === 'default' && duration > 0 && (
          <span className={styles.duration} aria-hidden="true">
            <EditorPlay size={16} />
            {timeLabel(duration)}
          </span>
        )}
        {controls && (
          <div ref={controlsBar} className={styles.controls}>
            {/* The surface above is the clip's button; this mark only shows its state. */}
            <span className={styles.icon} aria-hidden="true">
              {state === 'paused' ? <EditorPlay size={24} /> : <EditorPause size={24} />}
            </span>
            <div
              className={styles.scrubber}
              onKeyDown={(event) => {
                // A range uses these arrows to seek, even inside a carousel that pages with them.
                if (event.key === 'ArrowLeft' || event.key === 'ArrowRight') event.stopPropagation()
              }}
            >
              <Slider
                variant="media"
                min={0}
                max={duration || 1}
                step={0.1}
                value={Math.min(position, duration)}
                disabled={!duration}
                aria-label={labels.seek}
                aria-valuetext={clock}
                onChange={seek}
              />
            </div>
            <span className={styles.time}>{clock}</span>
            <button
              type="button"
              className={styles.iconButton}
              data-carousel-swipe=""
              aria-label={muted ? labels.unmute : labels.mute}
              onClick={toggleMute}
            >
              <AudioIcon size={24} aria-hidden="true" />
            </button>
          </div>
        )}
      </div>
      <div className={styles.footer}>
        <span className={styles.creator}>
          <ProfilePic name={item.creator.name} src={item.creator.avatarUrl || fallbackAvatar} alt="" size={32} loading="lazy" />
          {item.creator.href ? (
            <a className={styles.name} href={item.creator.href}>
              {item.creator.name}
            </a>
          ) : (
            <span className={styles.name}>{item.creator.name}</span>
          )}
        </span>
        {item.info ? <span className={styles.info}>{item.info}</span> : null}
      </div>
    </Root>
  )
}
