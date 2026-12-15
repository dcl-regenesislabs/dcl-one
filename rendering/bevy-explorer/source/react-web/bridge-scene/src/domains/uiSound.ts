// UI sounds: the page decides when a sound is due (for a chat line: the conversation's
// notification ping setting, whether the line mentions the user, which conversation is selected;
// for a control: what it is and whether it is disabled) and names it; this scene plays the clip
// from its own content, through a scene audio source with no position (`global`). Two sounds may
// share a clip and differ in volume or pitch: each has its own audio source.
// The engine restarts a clip that is still sounding only for the same component sent again or a
// new `currentTime`, and a play here changes the pitch: the clip is stopped, then started.
//   to: AudioSource on an entity per clip
import { AudioSource, engine, type Entity } from '@dcl/sdk/ecs'
import type { Ctx } from '../bridge'
import type { UiSound } from '@explorer-core/engine/protocol'

interface Clip {
  url: string
  volume: number
  /** Each play is pitched by a random amount up to this, either way. */
  pitchVariation: number
}

const clip = (file: string, volume = 1, pitchVariation = 0.05): Clip => ({ url: `sounds/${file}`, volume, pitchVariation })

export const CLIPS: Record<UiSound, Clip> = {
  chatMessage: clip('chat_message_receive.wav'),
  chatMention: clip('chat_mention_receive.wav'),
  chatUnfocused: clip('chat_unfocused_receive.wav'),
  chatSend: clip('chat_message_send.wav'),
  chatInput: clip('chat_input_text.wav'),
  chatEmoji: clip('chat_swish_in.wav'),
  buttonPress: clip('button_press.wav'),
  buttonHover: clip('button_hover.wav'),
  buttonClose: clip('button_close.wav', 0.7, 0),
  tabSelect: clip('button_press.wav', 1, 0),
  toggleOn: clip('toggle_enable.wav'),
  toggleOff: clip('toggle_disable.wav'),
  sliderStep: clip('button_press.wav'),
  contextMenuOpen: clip('context_menu_open.wav'),
  menuOpen: clip('menu_widget_open.wav', 0.6, 0),
  menuClose: clip('menu_widget_close.wav', 0.6, 0),
  emoteWheelOpen: clip('emotes_open.wav', 0.6),
  emoteWheelClose: clip('emotes_close.wav', 0.6),
  friendsOpen: clip('toggle_enable.wav', 1, 0),
  friendsClose: clip('toggle_disable.wav', 1, 0),
  giftPopup: clip('gift_popup.mp3', 1, 0),
  searchInput: clip('chat_input_text.wav'),
  backpackEquip: clip('backpack_equip.wav', 1, 0),
  backpackUnequip: clip('menu_widget_close.wav', 1, 0),
  mapHover: clip('map_hover.wav', 1, 0),
  mapClick: clip('button_close.wav', 1, 0),
  mapZoomIn: clip('chat_swish_in.wav', 0.5, 0.1),
  mapZoomOut: clip('chat_swish_out.wav', 0.5, 0.1),
  toastFriendRequest: clip('friend_request.wav', 1, 0),
  toastFriendAccepted: clip('jingle_add_favorite.wav', 1, 0),
  toastReward: clip('jingle_like.wav', 1, 0),
  toastGift: clip('gift_notification.mp3', 1, 0),
  toastFriendOnline: clip('emotes_highlight.wav')
}

// The engine can apply two ticks of this scene in one frame and then sees only the later write.
const TICKS_STOPPED = 2

export function registerUiSound(ctx: Ctx): void {
  const players = new Map<UiSound, Entity>()
  const player = (sound: UiSound, c: Clip): Entity => {
    let entity = players.get(sound)
    if (entity == null) {
      entity = engine.addEntity()
      AudioSource.create(entity, { audioClipUrl: c.url, playing: false, loop: false, global: true, volume: c.volume })
      players.set(sound, entity)
    }
    return entity
  }
  const requested = new Set<UiSound>()
  const ticksToStart = new Map<UiSound, number>()
  ctx.on('playUiSound', (msg) => {
    if (CLIPS[msg.sound] != null && !ticksToStart.has(msg.sound)) requested.add(msg.sound)
  })
  ctx.push(() => {
    for (const [sound, ticks] of ticksToStart) {
      if (ticks > 1) {
        ticksToStart.set(sound, ticks - 1)
        continue
      }
      ticksToStart.delete(sound)
      const c = CLIPS[sound]
      // from the start, even while the previous play of the same clip is still sounding
      AudioSource.playSound(player(sound, c), c.url, true)
    }
    for (const sound of requested) {
      const c = CLIPS[sound]
      const source = AudioSource.getMutable(player(sound, c))
      source.playing = false
      source.pitch = 1 + (Math.random() * 2 - 1) * c.pitchVariation
      ticksToStart.set(sound, TICKS_STOPPED)
    }
    requested.clear()
  })
}
