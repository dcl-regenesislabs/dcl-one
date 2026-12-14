// Chat: incoming messages and reactions, sending both, and the nearby-players roster.
//   from: BevyApi.getChatStream() / sendChat(), getChatReactionStream() / sendChatReaction(),
//         @dcl/sdk PlayerIdentityData (nearby roster)
//         + the ENGINE's profile cache (~system/Players getPlayerData) for faces.
import { engine, PlayerIdentityData, PointerLock } from '@dcl/sdk/ecs'
import { getPlayer } from '@dcl/sdk/players'
import { getPlayerData } from '~system/Players'
import { BevyApi } from '../bevy-api'
import type { AvatarModifierSnapshot } from './avatarModifiers'
import { httpOrUndef, profileKey } from './profile'
import { relay, throttleByDt } from '../system-helpers'
import type { Ctx } from '../bridge'
import type { NearbyMember } from '@explorer-core/engine/protocol'

export function registerChat(ctx: Ctx, avatarModifiers: () => AvatarModifierSnapshot): void {
  // React → engine.
  ctx.on('sendChat', (msg) => {
    BevyApi.sendChat(msg.message, msg.channel)
  })
  ctx.on('sendChatReaction', (msg) => {
    BevyApi.sendChatReaction(msg.channel, msg.messageId, msg.emoji, msg.remove, msg.participated)
  })
  // The engine draws the chat bubbles; a translation (or the original back) replaces the text of
  // the one still showing this message.
  ctx.on('chatBubbleText', (msg) => {
    BevyApi.setChatBubbleText(msg.messageId, msg.message)
  })

  // Incoming chat stream → React (we're the only consumer now the SDK7 chat UI is gone).
  relay('chat', async () => await BevyApi.getChatStream(), (m) => {
    if (m.message.indexOf('␑') === 0) return // engine control message
    ctx.send({ kind: 'chat', chat: { sender: m.sender_address, message: m.message, channel: m.channel, messageId: m.message_id } })
  })

  relay('chatReaction', async () => await BevyApi.getChatReactionStream(), (r) => {
    ctx.send({
      kind: 'chatReaction',
      reaction: { channel: r.channel, messageId: r.message_id, emoji: r.emoji, from: r.from, remove: r.remove }
    })
  })

  // Enter → focus chat, on both native (the engine reads keys off the OS window) and web (winit
  // sees window-level keys): the engine's "Chat" action becomes a dedicated focusChat message.
  // The page deliberately doesn't map 'Chat' in its systemAction dispatcher — this is the one
  // path.
  let freeCursorPending = false
  relay('chatAction', async () => await BevyApi.getSystemActionStream(), (a) => {
    if (a.action === 'Chat' && a.pressed) {
      freeCursorPending = true
      ctx.send({ kind: 'focusChat' })
    }
  })

  // Release the engine's camera-look on NATIVE when Enter opens chat: writing isPointerLocked=false on
  // CameraEntity frees the engine's OS cursor grab so the mouse stops driving the camera while you type
  // (chat focus is `uiFocus.text`, not `ui`, so the engine doesn't free it itself). On web this write
  // isn't reached — the engine never sees Enter there — so the release is page-side (requestFocusChat
  // calls document.exitPointerLock). Must run in a frame system, NOT the async callback above: an async
  // component write doesn't flush to the engine.
  ctx.push(() => {
    if (!freeCursorPending) return
    freeCursorPending = false
    const pl = PointerLock.getMutableOrNull(engine.CameraEntity)
    if (pl != null) pl.isPointerLocked = false
  })

  // Scene identity includes room-only peers. Nearby uses the last known Pulse membership.
  // Rebuild about every three seconds and publish on change.
  // Faces come from the engine's profile cache, which already holds every nearby player's profile
  // for their nametag: one RPC per address, answered once the engine has resolved it. An address
  // it couldn't resolve is dropped, so the next tick asks again.
  const faces = new Map<string, string | undefined>()
  const claimed = new Map<string, boolean>()
  // Addresses whose profile the engine has changed since we asked (a new version, or the server's
  // snapshots landing at the same one): asked again, keeping the old face up meanwhile.
  const stale = new Set<string>()
  relay('chatProfile', async () => await BevyApi.getProfileChangedStream(), (ev) => {
    const key = profileKey(ev.address)
    if (faces.has(key)) stale.add(key)
  })
  let lastKey = ''
  ctx.push(throttleByDt(3, () => {
    const { pulseAbsent, moderated } = avatarModifiers()
    const members: NearbyMember[] = []
    for (const [, data] of engine.getEntitiesWith(PlayerIdentityData)) {
      const address = data.address
      const key = profileKey(address)
      // nor a player the engine hides from the local user (blocked either way, or banned here)
      if (pulseAbsent.has(key) || moderated.has(key)) continue
      if (!faces.has(key) || stale.has(key)) {
        const refreshing = faces.has(key)
        stale.delete(key)
        if (!refreshing) faces.set(key, undefined)
        getPlayerData({ userId: address })
          .then((res) => {
            faces.set(key, httpOrUndef(res.data?.avatar?.snapshots?.face256))
            claimed.set(key, (res.data as { hasClaimedName?: boolean } | undefined)?.hasClaimedName === true)
          })
          .catch(() => {
            if (refreshing) {
              stale.add(key)
            } else {
              faces.delete(key)
              claimed.delete(key)
            }
          })
      }
      members.push({
        address,
        name: getPlayer({ userId: address })?.name ?? '',
        picture: faces.get(key),
        claimed: claimed.get(key)
      })
    }
    // Forget players who left, so the caches don't grow for the whole session.
    const present = new Set(members.map((m) => profileKey(m.address)))
    for (const k of faces.keys()) if (!present.has(k)) faces.delete(k)
    for (const k of claimed.keys()) if (!present.has(k)) claimed.delete(k)
    for (const k of stale) if (!present.has(k)) stale.delete(k)
    const key = members.map((m) => `${m.address}:${m.picture ?? ''}:${String(m.claimed)}`).sort().join(',')
    if (key === lastKey) return
    lastKey = key
    ctx.send({ kind: 'members', members })
  }))
}
