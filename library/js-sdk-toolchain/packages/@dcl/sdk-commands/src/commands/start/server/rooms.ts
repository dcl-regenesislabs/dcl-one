import { Writer } from 'protobufjs/minimal'
import type { WebSocket } from 'ws'
import type { IConfigComponent, ILoggerComponent, IMetricsComponent } from '@well-known-components/interfaces'
import { validateMetricsDeclaration } from '@well-known-components/metrics'
import { WsPacket } from '../../../generated/decentraland/kernel/comms/rfc5/ws_comms.gen'

/**
 * The preview's comms rooms (RFC 5 over WebSocket): every peer in a room receives the
 * updates of the others. The `@dcl/mini-comms` handshake hands authenticated sockets
 * to this component.
 *
 * The `@dcl/mini-comms` rooms adapter is not used: it builds packets as plain objects for
 * the protocol it was compiled with, and a newer `@dcl/protocol` encoder throws on the
 * fields those objects lack (`WsPeerUpdate.recipients`). Encoding with this package's
 * own generated protocol lets the compiler check every packet built here.
 *
 * `WsPeerUpdate.recipients` is not honoured: an update reaches every other peer in the
 * room, as it always did here.
 */
export type RoomComponent = {
  addSocketToRoom(ws: WebSocket, address: string, room: string): void
  isAddressConnected(address: string): boolean
}

type RoomSocket = {
  ws: WebSocket
  address: string
  alias: number
  room: string
}

export const roomsMetrics = validateMetricsDeclaration({
  dcl_ws_rooms_count: {
    help: 'Current amount of rooms',
    type: 'gauge'
  },
  dcl_ws_rooms_sent_messages_total: {
    help: 'Total amount of relayed peer updates',
    type: 'counter'
  },
  dcl_ws_rooms_connections: {
    help: 'Current amount of connections',
    type: 'gauge'
  },
  dcl_ws_rooms_connections_total: {
    help: 'Total amount of connections',
    type: 'counter'
  },
  dcl_ws_rooms_kicks_total: {
    help: 'Total amount of kicked players',
    type: 'counter'
  },
  dcl_ws_rooms_unknown_sent_messages_total: {
    help: 'Total amount of unknown messages',
    type: 'counter'
  },
  dcl_ws_rooms_dropped_unreliable_messages_total: {
    help: 'Total amount of dropped unreliable messages',
    type: 'counter'
  }
})

export function craftMessage(packet: WsPacket): Uint8Array {
  return WsPacket.encode(packet, new Writer()).finish()
}

export async function createRoomsComponent(components: {
  logs: ILoggerComponent
  metrics: IMetricsComponent<keyof typeof roomsMetrics>
  config: IConfigComponent
}): Promise<RoomComponent> {
  const rooms = new Map<string, Set<RoomSocket>>()
  const addressToSocket = new Map<string, RoomSocket>()
  const logger = components.logs.getLogger('RoomsComponent')
  const unreliableThreshold = (await components.config.getNumber('WS_MAX_BUFFERED_AMOUNT')) || 0
  let connectionCounter = 0

  function getRoom(room: string) {
    let sockets = rooms.get(room)
    if (!sockets) {
      logger.debug('Creating room', { room })
      sockets = new Set()
      rooms.set(room, sockets)
    }
    components.metrics.observe('dcl_ws_rooms_count', {}, rooms.size)
    return sockets
  }

  function observeConnectionCount() {
    components.metrics.observe('dcl_ws_rooms_connections', {}, addressToSocket.size)
  }

  // Tells the rest of the room the peer left, and deletes the room once empty. A kicked
  // socket comes back through here from its own 'close' event, which changes nothing.
  function removeFromRoom(roomSocket: RoomSocket) {
    const sockets = rooms.get(roomSocket.room)
    if (!sockets?.delete(roomSocket)) return
    logger.debug('Disconnecting user', { room: roomSocket.room, address: roomSocket.address, alias: roomSocket.alias })
    if (addressToSocket.get(roomSocket.address) === roomSocket) addressToSocket.delete(roomSocket.address)
    if (sockets.size === 0) {
      logger.debug('Destroying room', { room: roomSocket.room })
      rooms.delete(roomSocket.room)
      components.metrics.observe('dcl_ws_rooms_count', {}, rooms.size)
    } else {
      const leave = craftMessage({
        message: { $case: 'peerLeaveMessage', peerLeaveMessage: { alias: roomSocket.alias } }
      })
      broadcastToRoom(sockets, leave, roomSocket, true)
    }
    observeConnectionCount()
  }

  // An unreliable message is dropped while the socket's send buffer is over the threshold,
  // and any message while the socket is paused.
  function sendMessage(ws: WebSocket, message: Uint8Array, reliable: boolean) {
    if (ws.readyState !== ws.OPEN) return
    if ((ws.bufferedAmount > unreliableThreshold && !reliable) || ws.isPaused) {
      components.metrics.increment('dcl_ws_rooms_dropped_unreliable_messages_total')
      return
    }
    try {
      ws.send(message, (err) => {
        if (err) ws.terminate()
      })
    } catch {
      ws.terminate()
    }
  }

  function broadcastToRoom(sockets: Set<RoomSocket>, message: Uint8Array, exclude: RoomSocket, reliable: boolean) {
    for (const peer of sockets) {
      if (peer !== exclude) sendMessage(peer.ws, message, reliable)
    }
  }

  function addSocketToRoom(ws: WebSocket, address: string, room: string) {
    // The handshake awaits the signature check before handing the socket over. A client that
    // left during that wait already fired its 'close', so registering it would leave a peer
    // that never leaves.
    if (ws.readyState !== ws.OPEN) return
    const roomSocket: RoomSocket = { ws, alias: ++connectionCounter, address, room }
    logger.debug('Connecting user', { room, address, alias: roomSocket.alias })

    // One session per address: the newer one replaces the older.
    const kicked = addressToSocket.get(address)
    if (kicked) {
      logger.info('Kicking user', { room, address, alias: kicked.alias })
      sendMessage(
        kicked.ws,
        craftMessage({ message: { $case: 'peerKicked', peerKicked: { reason: 'Already logged in' } } }),
        true
      )
      kicked.ws.close()
      removeFromRoom(kicked)
      components.metrics.increment('dcl_ws_rooms_kicks_total')
    }

    const sockets = getRoom(room)
    sockets.add(roomSocket)
    addressToSocket.set(address, roomSocket)

    ws.on('error', (err) => {
      logger.error(err)
      removeFromRoom(roomSocket)
    })
    ws.on('close', () => removeFromRoom(roomSocket))
    ws.on('message', (body: Buffer) => {
      // A kicked socket is still closing, and `ws` delivers its frames until it closes. The
      // room was already told it left, so relaying them would show a peer under a dead alias.
      if (!sockets.has(roomSocket)) return
      let packet: WsPacket
      try {
        packet = WsPacket.decode(body)
      } catch {
        components.metrics.increment('dcl_ws_rooms_unknown_sent_messages_total')
        return
      }
      if (packet.message?.$case !== 'peerUpdateMessage') {
        // Unknown messages are accepted, for protocol extensibility; the peer stays connected.
        components.metrics.increment('dcl_ws_rooms_unknown_sent_messages_total')
        return
      }
      const { body: update, unreliable } = packet.message.peerUpdateMessage
      const relayed = craftMessage({
        message: {
          $case: 'peerUpdateMessage',
          peerUpdateMessage: { fromAlias: roomSocket.alias, body: update, unreliable, recipients: [] }
        }
      })
      broadcastToRoom(sockets, relayed, roomSocket, !unreliable)
      components.metrics.increment('dcl_ws_rooms_sent_messages_total')
    })
    observeConnectionCount()

    // The new peer learns its alias and who is already here; the room learns it joined.
    const peerIdentities: Record<number, string> = {}
    for (const peer of sockets) {
      if (peer.address !== address) peerIdentities[peer.alias] = peer.address
    }
    sendMessage(
      ws,
      craftMessage({
        message: { $case: 'welcomeMessage', welcomeMessage: { alias: roomSocket.alias, peerIdentities } }
      }),
      true
    )
    broadcastToRoom(
      sockets,
      craftMessage({ message: { $case: 'peerJoinMessage', peerJoinMessage: { alias: roomSocket.alias, address } } }),
      roomSocket,
      true
    )
    components.metrics.increment('dcl_ws_rooms_connections_total')
  }

  return {
    addSocketToRoom,
    isAddressConnected: (address: string) => addressToSocket.has(address)
  }
}
