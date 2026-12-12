import { Color4 } from '@dcl/sdk/math';
import { isMobile as detectIsMobile } from '@dcl/sdk/platform';
// oxlint-disable-next-line no-unused-vars -- ReactEcs is required for JSX factory
import ReactEcs, {
  Label,
  Button as DCLButton,
  UiEntity,
  type ReactBasedUiSystem,
} from '@dcl/react-ecs';
import { EntityState, type Entity, type IEngine, type PointerEventsSystem } from '@dcl/ecs';
import {
  getComponents,
  type GetPlayerDataRes,
  type IPlayersHelper,
  type ISDKHelpers,
} from '../definitions';
import { VideoControl } from './VideoControl';
import { TextAnnouncementsControl } from './TextAnnouncementsControl';
import { SmartItemsControl } from './SmartItemsControl';
import { TextAnnouncements } from './TextAnnouncements';
import { getAssetsUrl } from './constants';
import { TabType } from './types';
import { ModerationControl, type SceneAdmin } from './ModerationControl';
import { getSceneAdmins, getSceneBans, type SceneBanUser } from './ModerationControl/api';
import { ModalUserList, UserListType } from './ModerationControl/UsersList';
import {
  findActiveCastScreenIndex,
  getAdminToolkitVideoControl,
  getVideoPlayers,
  selectedTrack,
} from './VideoControl/utils';
import { SpeakerShowcase } from './VideoControl/DclCast/SpeakerShowcase';
import SharePresentationModal from './VideoControl/DclCast/SharePresentationModal';
import { isPreview } from './fetch-utils';
import {
  initAdminMessageBus,
  getAdminMessageBus,
  readDefaultVideoSources,
} from './admin-message-bus';
import { sceneScreenStore } from './scene-screens';
import { state } from './store';
import {
  setActiveTab,
  togglePanel,
  showPresentation,
  setAdminToolkitUiEntity,
  setShowcaseActiveTrack,
} from './actions';
import type { State as CastState } from '@dcl/sdk/cast';
import { cast, closeCast, ensurePresenter } from './cast';
import { COLORS, RADIUS, SPACING, TYPE } from './theme';
import { IconTab, Divider } from './Primitives';
import { getAdminConfig, getAdminEntityOrNull } from './config';

export { setAdminConfig, clearAdminConfig, getAdminConfig, getAdminEntityOrNull } from './config';

// Mobile scaling: shrink the virtual canvas on
// mobile so the SDK's global UI scale factor — min(screen/virtual), see
// @dcl/react-ecs getUiScaleFactor — multiplies EVERYTHING (geometry and
// fontSize) uniformly by MOBILE_UI_SCALE. We author a single base layout and
// mobile gets the zoom for free, including every child component's text.
const MOBILE_UI_SCALE = 2;
const BASE_VIRTUAL_UI_SIZE = { virtualWidth: 1920, virtualHeight: 1080 };
// Stacks the toolkit above the scene's own renderers. The explorer reads a
// renderer zIndex of 0 as "unset" (positional order), so this must be non-zero.
const ADMIN_TOOLKIT_UI_Z_INDEX = 1000;

function getVirtualUiSize() {
  return detectIsMobile()
    ? {
        virtualWidth: BASE_VIRTUAL_UI_SIZE.virtualWidth / MOBILE_UI_SCALE,
        virtualHeight: BASE_VIRTUAL_UI_SIZE.virtualHeight / MOBILE_UI_SCALE,
      }
    : BASE_VIRTUAL_UI_SIZE;
}

let sceneAdminsCache: SceneAdmin[] = [];
let sceneBansCache: SceneBanUser[] = [];

// Accessors so a custom (scene-side) admin panel can read the live admin/ban lists that this
// module keeps and refreshes — see the editable panel in the admin_toolkit smart item.
export function getSceneAdminsCache(): SceneAdmin[] {
  return sceneAdminsCache;
}
export function getSceneBansCache(): SceneBanUser[] {
  return sceneBansCache;
}

const ADMIN_ICONS = {
  get BTN_ADMIN_TOOLKIT_CONTROL() {
    return `${getAssetsUrl()}/icons/admin-panel-control-button.png`;
  },
  get BTN_ADMIN_TOOLKIT_BACKGROUND() {
    return `${getAssetsUrl()}/backgrounds/admin-tool-background.png`;
  },
};

// The editor starts using entities from [8001].
const ADMIN_TOOLS_ENTITY = 8000 as Entity;

function getAdminToolkitEntity(engine: IEngine) {
  return getAdminEntityOrNull(engine);
}

function getAdminToolkitComponent(engine: IEngine) {
  return getAdminConfig(engine);
}

export async function fetchSceneAdmins() {
  const [error, response] = await getSceneAdmins();

  if (error) {
    console.log(JSON.stringify({ error }));
    sceneAdminsCache = [];
    return;
  }
  sceneAdminsCache = (response ?? [])
    .map($ => ({
      name: $.name,
      address: $.admin,
      role: 'admin' as const,
      verified: !$.name.includes('#'),
      canBeRemoved: !!$.canBeRemoved,
    }))
    .sort(a => (a.canBeRemoved ? 1 : -1));
  if (adminDataInitialized) {
    getAdminMessageBus().updateAdminList(sceneAdminsCache);
  }
}

export async function fetchAndSyncSceneAdmins() {
  await fetchSceneAdmins();
  if (adminDataInitialized) {
    getAdminMessageBus().emitSyncAdmins();
  }
}

export async function fetchSceneBans() {
  const [error, response] = await getSceneBans();

  if (error) {
    sceneBansCache = [];
    return;
  }

  sceneBansCache = response?.results ?? [];
}

export function clearSceneBansCache() {
  sceneBansCache = [];
}

export function getSmartItems(engine: IEngine) {
  const adminToolkitComponent = getAdminToolkitComponent(engine);

  return Array.from(adminToolkitComponent.smartItemsControl.smartItems ?? []);
}

function initTextAnnouncementSync(engine: IEngine) {
  const { TextAnnouncements } = getComponents(engine);

  TextAnnouncements.createOrReplace(state.adminToolkitUiEntity, {
    text: '',
    author: '',
    id: '',
  });
}

let adminDataInitialized = false;
export async function initializeAdminData(
  engine: IEngine,
  sdkHelpers?: ISDKHelpers,
  playersHelper?: IPlayersHelper,
) {
  if (!adminDataInitialized) {
    const { VideoControlState } = getComponents(engine);

    setAdminToolkitUiEntity(getAdminToolkitEntity(engine) ?? engine.addEntity());

    initTextAnnouncementSync(engine);

    if (!VideoControlState.getOrNull(state.adminToolkitUiEntity)) {
      VideoControlState.create(state.adminToolkitUiEntity);
    }

    sdkHelpers?.syncEntity?.(
      state.adminToolkitUiEntity,
      [VideoControlState.componentId],
      ADMIN_TOOLS_ENTITY,
    );

    // Read before the await: a visitor's write can land while the admin list loads.
    const defaultSources = readDefaultVideoSources(engine);

    // The ban list is read when an admin opens it: a visitor may not read it.
    await fetchSceneAdmins();

    initAdminMessageBus(
      engine,
      sceneAdminsCache,
      state.adminToolkitUiEntity,
      playersHelper,
      fetchSceneAdmins,
      defaultSources,
      sceneScreenStore,
    );

    adminDataInitialized = true;

    console.log('initializeAdminData - initialized');
  }
}

// The panel renderer: takes the mount context and returns the react-ecs tree for the whole
// admin overlay. Defaults to the built-in `uiComponent`; a scene-side smart item can pass its
// own editable copy (see the admin_toolkit `AdminPanel.tsx`) to customize the panel freely.
export type AdminPanelRenderer = (
  engine: IEngine,
  pointerEventsSystem: PointerEventsSystem,
  sdkHelpers?: ISDKHelpers,
  playersHelper?: IPlayersHelper,
) => ReturnType<typeof uiComponent>;

export function createAdminToolkitUI(
  engine: IEngine,
  pointerEventsSystem: PointerEventsSystem,
  reactBasedUiSystem: ReactBasedUiSystem,
  sdkHelpers?: ISDKHelpers,
  playersHelper?: IPlayersHelper,
  renderPanel: AdminPanelRenderer = uiComponent,
): Entity {
  // The renderer is shared with the scene, so the toolkit registers as an
  // additional renderer keyed by its own entity: `setUiRenderer` here would
  // replace the scene's main UI. In a shared renderer the main UI's virtual
  // size wins, so the mobile size below only applies to scenes that set none.
  const uiRoot = engine.addEntity();
  initializeAdminData(engine, sdkHelpers, playersHelper).then(() => {
    // The smart item may have been removed while the admin data was loading.
    if (engine.getEntityState(uiRoot) !== EntityState.UsedEntity) return;
    console.log('createAdminToolkitUI - initialized');
    reactBasedUiSystem.addUiRenderer(
      uiRoot,
      () => renderPanel(engine, pointerEventsSystem, sdkHelpers, playersHelper),
      { ...getVirtualUiSize(), zIndex: ADMIN_TOOLKIT_UI_Z_INDEX },
    );

    // Follow the stream and Cast while this player is an admin of a scene with screens. A
    // presentation that starts opens the panel on the DCL Cast section, on any tab.
    let unsubscribe: (() => void) | undefined;
    let presenting = false;
    const detach = () => {
      if (!unsubscribe) return;
      unsubscribe();
      unsubscribe = undefined;
      presenting = false;
      closeCast();
    };
    const follow = () => {
      if (engine.getEntityState(uiRoot) !== EntityState.UsedEntity) {
        detach();
        engine.removeSystem(follow);
        return;
      }
      const active =
        isAllowedAdmin(engine, getAdminToolkitComponent(engine), playersHelper?.getPlayer()) &&
        Boolean(getAdminToolkitVideoControl(engine)?.isEnabled) &&
        getVideoPlayers(engine).length > 0;
      if (!active) {
        detach();
        return;
      }
      setShowcaseActiveTrack(selectedTrack(engine));
      if (unsubscribe) {
        ensurePresenter();
        return;
      }
      const handle = cast();
      const react = (following: CastState) => {
        const was = presenting;
        presenting = following.tag === 'following' && following.show.tag !== 'none';
        if (presenting && !was) showPresentation(findActiveCastScreenIndex(engine));
        ensurePresenter(following);
      };
      unsubscribe = handle.onChange(react);
      react(handle.state);
    };
    engine.addSystem(follow);
  });
  return uiRoot;
}

export function isAllowedAdmin(
  _engine: IEngine,
  adminToolkitEntitie: ReturnType<typeof getAdminToolkitComponent>,
  player: GetPlayerDataRes | null | undefined,
) {
  if (!player) return false;

  const playerAddress = player.userId.toLowerCase();
  const isAdmin = sceneAdminsCache.find($ => $.address === playerAddress);

  return isAdmin || isPreview();
}

const uiComponent = (
  engine: IEngine,
  _pointerEventsSystem: PointerEventsSystem,
  _sdkHelpers?: ISDKHelpers,
  playersHelper?: IPlayersHelper,
) => {
  const adminToolkitEntity = getAdminToolkitComponent(engine);
  const player = playersHelper?.getPlayer();
  const isPlayerAdmin = isAllowedAdmin(engine, adminToolkitEntity, player);
  const isMobile = detectIsMobile();

  // Mobile safe area (from Decentraland Building-for-Mobile guide):
  //   RED (unsafe) zones:
  //   - Left 25%  (full height)  → Chat, Search, Profile, Joystick, Emotes
  //   - Top-right  25% × 23%    → Profile access, camera controllers
  //   - Bottom-right 25% × 55%  → Interaction buttons
  //   GREEN (safe) zone = CENTER of screen

  // Desktop: row layout, anchored top-right (unchanged from original).
  // Mobile: row layout, anchored top-left inside the safe zone.
  const outerPosition = isMobile ? { top: 16, left: 300 } : { top: 120, right: 14 };
  const innerPosition = isMobile ? { left: 8, top: 2 } : { right: 8 };
  const toggleBtnSize = isMobile ? 54 : 42;

  return [
    <UiEntity
      uiTransform={{
        positionType: 'absolute',
        height: '100%',
        width: '100%',
      }}
    >
      {isPlayerAdmin ? (
        <UiEntity
          uiTransform={{
            positionType: 'absolute',
            flexDirection: isMobile ? 'row-reverse' : 'row',
            position: outerPosition,
          }}
        >
          <UiEntity
            uiTransform={{
              display: state.panelOpen ? 'flex' : 'none',
              width: 400,
              pointerFilter: 'block',
              flexDirection: 'column',
              margin: innerPosition,
              borderRadius: RADIUS.xl,
              borderWidth: 1,
              borderColor: COLORS.divider,
              overflow: 'hidden',
            }}
            uiBackground={{ color: COLORS.panel }}
          >
            <UiEntity
              uiTransform={{
                width: '100%',
                flexDirection: 'row',
                alignItems: 'center',
                justifyContent: 'space-between',
                padding: {
                  left: SPACING.xxl,
                  right: SPACING.xxl,
                  top: SPACING.xl,
                  bottom: SPACING.xl,
                },
                borderColor: COLORS.divider,
              }}
            >
              <Label
                value="<b>Admin tools</b>"
                fontSize={TYPE.header}
                color={COLORS.textPrimary}
              />
              <UiEntity uiTransform={{ flexDirection: 'row', alignItems: 'center' }}>
                <IconTab
                  name="users"
                  active={state.activeTab === TabType.MODERATION_CONTROL}
                  enabled={adminToolkitEntity.moderationControl.isEnabled && !isPreview()}
                  onClick={() => setActiveTab(TabType.MODERATION_CONTROL)}
                />
                <IconTab
                  name="tv"
                  active={state.activeTab === TabType.VIDEO_CONTROL}
                  enabled={adminToolkitEntity.videoControl.isEnabled}
                  onClick={() => setActiveTab(TabType.VIDEO_CONTROL)}
                />
                <IconTab
                  name="bolt"
                  active={state.activeTab === TabType.SMART_ITEMS_CONTROL}
                  enabled={adminToolkitEntity.smartItemsControl.isEnabled}
                  onClick={() => setActiveTab(TabType.SMART_ITEMS_CONTROL)}
                />
                <IconTab
                  name="message"
                  active={state.activeTab === TabType.TEXT_ANNOUNCEMENT_CONTROL}
                  enabled={adminToolkitEntity.textAnnouncementControl.isEnabled}
                  onClick={() => setActiveTab(TabType.TEXT_ANNOUNCEMENT_CONTROL)}
                />
              </UiEntity>
            </UiEntity>
            <Divider />
            <UiEntity
              uiTransform={{
                width: '100%',
                flexDirection: 'column',
                // Mobile: cap the tab content to the viewport and scroll the
                // overflow, so tall tabs (e.g. permissions) stay fully reachable.
                // The header above stays fixed; desktop is left untouched.
                maxHeight: isMobile ? '85vh' : undefined,
                overflow: isMobile ? 'scroll' : 'visible',
              }}
            >
              {state.activeTab === TabType.TEXT_ANNOUNCEMENT_CONTROL ? (
                <TextAnnouncementsControl
                  engine={engine}
                  state={state}
                  player={player}
                />
              ) : null}
              {state.activeTab === TabType.VIDEO_CONTROL ? (
                <VideoControl
                  engine={engine}
                  state={state}
                  playerAddress={player?.userId}
                />
              ) : null}
              {state.activeTab === TabType.SMART_ITEMS_CONTROL ? (
                <SmartItemsControl
                  engine={engine}
                  state={state}
                />
              ) : null}
              {state.activeTab === TabType.MODERATION_CONTROL && (
                <ModerationControl
                  engine={engine}
                  player={player}
                  sceneAdmins={sceneAdminsCache}
                />
              )}
            </UiEntity>
          </UiEntity>
          <UiEntity
            uiTransform={{
              display: 'flex',
              height: toggleBtnSize,
              width: toggleBtnSize,
              alignItems: 'center',
              alignContent: 'center',
              justifyContent: 'center',
              pointerFilter: 'block',
            }}
            uiBackground={{
              texture: {
                src: ADMIN_ICONS.BTN_ADMIN_TOOLKIT_BACKGROUND,
              },
              textureMode: 'stretch',
              color: Color4.create(1, 1, 1, 1),
            }}
          >
            <DCLButton
              value=""
              uiTransform={{
                height: toggleBtnSize - 2,
                width: toggleBtnSize - 2,
                alignItems: 'center',
                alignContent: 'center',
                justifyContent: 'center',
              }}
              uiBackground={{
                texture: {
                  src: ADMIN_ICONS.BTN_ADMIN_TOOLKIT_CONTROL,
                },
                textureMode: 'stretch',
                color: Color4.create(1, 1, 1, 1),
              }}
              onMouseDown={() => togglePanel()}
            />
          </UiEntity>
        </UiEntity>
      ) : null}
      <TextAnnouncements
        engine={engine}
        state={state}
      />
    </UiEntity>,
    state.moderationControl.showModalAdminList && (
      <ModalUserList
        users={sceneAdminsCache ?? []}
        engine={engine}
        type={UserListType.ADMIN}
      />
    ),
    state.moderationControl.showModalBanList && (
      <ModalUserList
        users={sceneBansCache ?? []}
        engine={engine}
        type={UserListType.BAN}
      />
    ),
    isPlayerAdmin &&
      state.videoControl.showcase.show &&
      state.videoControl.showcase.onSelectTrack &&
      state.videoControl.showcase.onSetDefault &&
      state.videoControl.showcase.onClose && (
        <SpeakerShowcase
          participants={state.videoControl.participants}
          activeTrackSid={selectedTrack(engine)}
          onSelectTrack={state.videoControl.showcase.onSelectTrack}
          onSetDefault={state.videoControl.showcase.onSetDefault}
          onClose={state.videoControl.showcase.onClose}
        />
      ),
    isPlayerAdmin &&
      state.videoControl.sharePresentation.show &&
      state.videoControl.sharePresentation.onClose && (
        <SharePresentationModal onClose={state.videoControl.sharePresentation.onClose} />
      ),
  ];
};
