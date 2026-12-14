import type { DeepReadonlyObject, Entity, IEngine, PBVideoPlayer } from '@dcl/ecs';
import type { AdminTools } from '../../definitions';
import { LIVEKIT_STREAM_SRC, VIDEO_URL_TYPE } from '../../definitions';
import { getExplorerComponents } from '../../components';
import { state } from '../store';
import { getAdminMessageBus, type VideoSource } from '../admin-message-bus';
import { getAdminConfigOrNull } from '../config';
import { DEFAULT_VOLUME } from '.';

interface VideoPlayerControls {
  play(): void;
  pause(): void;
  restart(): void;
  setVolume(volume: number): void;
  setVolumeExact(volume: number): void;
  /** `source`: the section that puts the room's stream on the screen. */
  setSource(url: string, source?: Exclude<VideoSource, 'video-url'>): void;
  setLoop(loop: boolean): void;
}

export function getAdminToolkitVideoControl(engine: IEngine) {
  return getAdminConfigOrNull(engine)?.videoControl ?? null;
}

export function getVideoPlayers(
  engine: IEngine,
): NonNullable<AdminTools['videoControl']['videoPlayers']> {
  const adminToolkitVideoControl = getAdminToolkitVideoControl(engine);

  if (
    !adminToolkitVideoControl ||
    !adminToolkitVideoControl.videoPlayers ||
    adminToolkitVideoControl.videoPlayers.length === 0
  )
    return [];

  return Array.from(adminToolkitVideoControl.videoPlayers);
}

function checkVideoPlayerSound(entity: Entity, engine: IEngine) {
  const videoControl = getAdminToolkitVideoControl(engine);
  const { VideoPlayer } = getExplorerComponents(engine);

  if (videoControl?.disableVideoPlayersSound) {
    const video = VideoPlayer.get(entity);
    if (video.volume) {
      VideoPlayer.getMutable(entity).volume = 0;
    }
  }
}

export function createVideoPlayerControls(entity: Entity, engine: IEngine): VideoPlayerControls {
  const videoControl = getAdminToolkitVideoControl(engine);
  const { VideoPlayer } = getExplorerComponents(engine);

  checkVideoPlayerSound(entity, engine);

  return {
    play: () => {
      getAdminMessageBus().emitSetVideo(entity, { playing: true, position: undefined });
    },
    pause: () => {
      getAdminMessageBus().emitSetVideo(entity, { playing: false, position: undefined });
    },
    restart: () => {
      getAdminMessageBus().emitSetVideo(entity, { playing: true, position: 0 });
    },
    setVolume: volumeOrStep => {
      if (videoControl?.disableVideoPlayersSound) {
        return;
      }
      const video = VideoPlayer.getOrNull(entity);
      if (!video) return;
      let newVolume: number;
      if (volumeOrStep === 0) {
        newVolume = 0;
      } else {
        const steps = Math.round((video.volume ?? DEFAULT_VOLUME) * 10);
        const newSteps = Math.max(0, Math.min(10, steps + (volumeOrStep as number) * 10));
        newVolume = newSteps / 10;
      }
      getAdminMessageBus().emitSetVideo(entity, { volume: newVolume, position: undefined });
    },
    setVolumeExact: volume => {
      if (videoControl?.disableVideoPlayersSound) return;
      const clamped = Math.max(0, Math.min(1, volume));
      getAdminMessageBus().emitSetVideo(entity, { volume: clamped, position: undefined });
    },
    setSource: (url, source) => {
      getAdminMessageBus().emitSetVideo(entity, { src: url, playing: true, source });
    },
    setLoop(loop) {
      getAdminMessageBus().emitSetVideo(entity, { loop, position: undefined });
    },
  };
}

export function useSelectedVideoPlayer(
  engine: IEngine,
): [Entity, DeepReadonlyObject<PBVideoPlayer>] | null {
  const { VideoPlayer } = getExplorerComponents(engine);
  const videoPlayers = getVideoPlayers(engine);

  if (videoPlayers.length === 0) return null;

  const selectedVideoPlayer = videoPlayers[state.videoControl.selectedVideoPlayer ?? 0];
  if (!selectedVideoPlayer) return null;

  const entity = selectedVideoPlayer.entity as Entity;
  const videoPlayer = VideoPlayer.getOrNull(entity);
  return videoPlayer ? [entity, videoPlayer] : null;
}

export const CAST_SRC_PREFIX = 'livekit-video://';

// Index of the first video player currently showing the DCL Cast stream, or
// undefined if none. Used to point the panel at the screen that is actually
// casting when auto-opening on a presentation start.
export function findActiveCastScreenIndex(engine: IEngine): number | undefined {
  const { VideoPlayer } = getExplorerComponents(engine);
  const videoPlayers = getVideoPlayers(engine);
  for (let i = 0; i < videoPlayers.length; i++) {
    const entity = videoPlayers[i].entity as Entity;
    const video = VideoPlayer.getOrNull(entity);
    if (video?.src?.startsWith(CAST_SRC_PREFIX)) return i;
  }
  return undefined;
}

/**
 * The speaker's track that the selected screen plays; none while it plays the room's stream. Read
 * from the bus: a visitor can write the screen's component.
 */
export function selectedTrack(engine: IEngine): string | undefined {
  const entity = useSelectedVideoPlayer(engine)?.[0];
  const src = entity && getAdminMessageBus().src(entity);
  return src?.startsWith(CAST_SRC_PREFIX) && src !== LIVEKIT_STREAM_SRC ? src : undefined;
}

export function isVideoUrl(url: string): boolean {
  return url.startsWith(VIDEO_URL_TYPE);
}

/** What the URL section's control does. With nothing typed it shows the screen's state, the same on every panel. */
export function urlAction(src: string | undefined, typed: string) {
  if (!src || !isVideoUrl(src)) return 'Activate';
  return typed && typed !== src ? 'Update' : 'Deactivate';
}
