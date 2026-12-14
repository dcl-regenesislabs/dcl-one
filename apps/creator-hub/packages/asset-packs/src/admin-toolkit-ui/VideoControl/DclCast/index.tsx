// oxlint-disable-next-line no-unused-vars -- ReactEcs is the JSX factory
import ReactEcs, { UiEntity } from '@dcl/react-ecs';
import type { DeepReadonlyObject, Entity, IEngine, PBVideoPlayer } from '@dcl/ecs';
import { LIVEKIT_STREAM_SRC } from '../../../definitions';
import type { State } from '../../types';
import { clearInterval, setInterval } from '../../utils';
import { getActiveStreams, groupTracksByParticipant, type FlattenedTrack } from '../api';
import { createVideoPlayerControls } from '../utils';
import { openShowcase, closeShowcase, setParticipants } from '../../actions';
import { activeCast, castGeneration, castState, keyView, onCastClose, sendCast } from '../../cast';
import { COLORS, SPACING, TYPE } from '../../theme';
import { SectionHeader, Icon } from '../../Primitives';
import { Confirm, KeyStatus } from '../KeyStatus';
import DclCastInfo from './DclCastInfo';
import PresentationPanel from './PresentationPanel';

let showcase: { engine: IEngine; timer: ReturnType<typeof setInterval> } | undefined;
let showcaseGen = 0;
let openingShowcase = false;

// A stream list read that is still pending after this time is given up.
export const STREAM_READ_DEADLINE_MS = 5000;

/**
 * Reads the stream list. A read that passes the deadline gives `undefined`, as a read with no
 * list, and its late answer is dropped: a read that never settles must not hold the Speakers
 * button or the list.
 */
function readStreams(engine: IEngine): Promise<FlattenedTrack[] | undefined> {
  return new Promise((resolve, reject) => {
    let settled = false;
    const settle = (end: () => void) => {
      if (settled) return;
      settled = true;
      clearInterval(engine, deadline);
      end();
    };
    const deadline = setInterval(
      engine,
      () => settle(() => resolve(undefined)),
      STREAM_READ_DEADLINE_MS,
    );
    getActiveStreams().then(
      tracks => settle(() => resolve(tracks)),
      error => settle(() => reject(error)),
    );
  });
}

/** Cancels any pending showcase fetch and stops the active showcase polling timer. */
export function abortShowcase(): void {
  showcaseGen += 1;
  openingShowcase = false;
  if (!showcase) return;
  clearInterval(showcase.engine, showcase.timer);
  showcase = undefined;
}

onCastClose(abortShowcase);

const DclCast = ({
  engine,
  state,
  entity,
  video,
}: {
  engine: IEngine;
  state: State;
  entity: Entity;
  video: DeepReadonlyObject<PBVideoPlayer> | undefined;
}) => {
  if (state.videoControl.ask) return <Confirm />;
  const controls = createVideoPlayerControls(entity, engine);
  const attachGen = castGeneration();
  const current = castState();
  const show = current?.tag === 'following' ? current.show : { tag: 'none' as const };
  const view = keyView(current);
  const links = view.tag === 'key' && view.key.links;

  const onShowShowcaseModal = async () => {
    if (!activeCast(attachGen)) return;
    if (openingShowcase || state.videoControl.showcase.show) return;
    const gen = ++showcaseGen;
    openingShowcase = true;
    try {
      let reading = false;
      const refresh = async () => {
        // One read at a time: a slow read that ends late must not replace a newer list.
        if (reading || gen !== showcaseGen || !activeCast(attachGen)) return;
        reading = true;
        try {
          const tracks = await readStreams(engine);
          if (gen !== showcaseGen || !activeCast(attachGen)) return;
          if (tracks) setParticipants(groupTracksByParticipant(tracks));
        } catch {
          // Transient stream-list read failures must not surface as unhandled rejections.
        } finally {
          reading = false;
        }
      };
      await refresh();
      if (gen !== showcaseGen || !activeCast(attachGen)) return;
      if (showcase) clearInterval(showcase.engine, showcase.timer);
      const timer = setInterval(engine, refresh, 1000);
      showcase = { engine, timer };
      openShowcase({
        onSelectTrack: (track: FlattenedTrack) => {
          if (!activeCast(attachGen)) return;
          controls.setSource(track.sid, 'dcl-cast');
        },
        onSetDefault: () => {
          if (!activeCast(attachGen)) return;
          controls.setSource(LIVEKIT_STREAM_SRC, 'dcl-cast');
        },
        onClose: () => {
          if (gen !== showcaseGen || !activeCast(attachGen)) return;
          clearInterval(engine, timer);
          if (showcase?.timer === timer) showcase = undefined;
          showcaseGen += 1;
          closeShowcase();
        },
      });
    } finally {
      if (gen === showcaseGen) openingShowcase = false;
    }
  };

  return (
    <UiEntity uiTransform={{ flexDirection: 'column', width: '100%' }}>
      <SectionHeader
        title="DCL Cast room"
        right={
          view.tag === 'key' && (
            <UiEntity uiTransform={{ flexDirection: 'row', alignItems: 'center' }}>
              <Icon
                name="clock"
                size={13}
                color={COLORS.textSecondary}
                uiTransform={{ margin: { right: SPACING.xs } }}
              />
              <UiEntity
                uiText={{
                  value: `Expires in ${view.expires}`,
                  fontSize: TYPE.label,
                  color: COLORS.textSecondary,
                }}
              />
            </UiEntity>
          )
        }
      />
      <UiEntity
        uiTransform={{
          width: '100%',
          height: 36,
          margin: { top: SPACING.lg, bottom: SPACING.xl },
        }}
        uiText={{
          value: 'Stream camera and screen from the browser to a screen in your scene.',
          fontSize: TYPE.label,
          color: COLORS.textSecondary,
          textAlign: 'top-left',
          textWrap: 'wrap',
        }}
      />
      <KeyStatus
        engine={engine}
        view={view}
        get={(view.tag === 'none' || (view.tag === 'key' && !links)) && 'Get Cast links'}
        onGet={() => {
          if (!activeCast(attachGen)) return;
          sendCast({ do: 'link' });
        }}
      />
      {links ? (
        <DclCastInfo
          links={links}
          entity={entity}
          engine={engine}
          video={video}
          onShowShowcaseModal={onShowShowcaseModal}
        />
      ) : (
        show.tag !== 'none' && <PresentationPanel show={show} />
      )}
    </UiEntity>
  );
};

export default DclCast;
