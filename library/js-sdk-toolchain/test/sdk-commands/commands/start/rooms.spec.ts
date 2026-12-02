import { createTestMetricsComponent } from '@well-known-components/metrics'
import { createRecordConfigComponent } from '@well-known-components/env-config-provider'

import {
  createRoomsComponent,
  roomsMetrics
} from '../../../../packages/@dcl/sdk-commands/src/commands/start/server/rooms'
import { WsPacket } from '../../../../packages/@dcl/sdk-commands/src/generated/decentraland/kernel/comms/rfc5/ws_comms.gen'

class FakeSocket {
  readonly OPEN = 1
  readyState = 1
  bufferedAmount = 0
  isPaused = false
  sent: WsPacket[] = []
  closed = false
  private handlers = new Map<string, ((...args: any[]) => void)[]>()

  on(event: string, handler: (...args: any[]) => void) {
    this.handlers.set(event, [...(this.handlers.get(event) ?? []), handler])
  }

  emit(event: string, ...args: any[]) {
    for (const handler of this.handlers.get(event) ?? []) handler(...args)
  }

  send(message: Uint8Array, callback?: (err?: Error) => void) {
    this.sent.push(WsPacket.decode(message))
    callback?.()
  }

  terminate() {
    this.closed = true
  }

  // As with the `ws` library, closing starts the closing handshake; the 'close' event comes
  // later, when the test emits it.
  close() {
    this.closed = true
    this.readyState = 2
  }

  receive(packet: WsPacket) {
    this.emit('message', Buffer.from(WsPacket.encode(packet).finish()))
  }

  cases() {
    return this.sent.map((packet) => packet.message?.$case)
  }
}

async function createRooms() {
  const logger = { debug: jest.fn(), info: jest.fn(), error: jest.fn(), warn: jest.fn(), log: jest.fn() }
  return createRoomsComponent({
    logs: { getLogger: () => logger },
    metrics: createTestMetricsComponent(roomsMetrics),
    config: createRecordConfigComponent({})
  })
}

function join(rooms: Awaited<ReturnType<typeof createRooms>>, address: string, socket = new FakeSocket()) {
  rooms.addSocketToRoom(socket as any, address, 'room-1')
  return socket
}

function peerUpdate(body: Uint8Array, unreliable = false): WsPacket {
  return {
    message: { $case: 'peerUpdateMessage', peerUpdateMessage: { fromAlias: 0, body, unreliable, recipients: [] } }
  }
}

describe('preview comms rooms', () => {
  it('relays a peer update to the rest of the room, from the sender alias', async () => {
    const rooms = await createRooms()
    const alice = join(rooms, '0xa')
    const bob = join(rooms, '0xb')
    const body = new Uint8Array([1, 2, 3])

    alice.receive({
      message: {
        $case: 'peerUpdateMessage',
        peerUpdateMessage: { fromAlias: 0, body, unreliable: false, recipients: ['0xb'] }
      }
    })

    const relayed = bob.sent[bob.sent.length - 1].message
    expect(relayed).toEqual({
      $case: 'peerUpdateMessage',
      peerUpdateMessage: { fromAlias: 1, body, unreliable: false, recipients: [] }
    })
    expect(alice.cases()).not.toContain('peerUpdateMessage')
  })

  it('welcomes a peer with the ones already there and announces it to them', async () => {
    const rooms = await createRooms()
    const alice = join(rooms, '0xa')
    const bob = join(rooms, '0xb')

    expect(bob.sent[0].message).toEqual({
      $case: 'welcomeMessage',
      welcomeMessage: { alias: 2, peerIdentities: { 1: '0xa' } }
    })
    expect(alice.sent[alice.sent.length - 1].message).toEqual({
      $case: 'peerJoinMessage',
      peerJoinMessage: { alias: 2, address: '0xb' }
    })
  })

  it('replaces an older session of the same address and announces its leave once', async () => {
    const rooms = await createRooms()
    const first = join(rooms, '0xa')
    const bob = join(rooms, '0xb')

    join(rooms, '0xa')
    expect(first.cases()).toContain('peerKicked')
    expect(first.closed).toBe(true)

    // The replaced socket's 'close' arrives after the new session is registered.
    first.emit('close')

    expect(bob.cases().filter((c) => c === 'peerLeaveMessage')).toHaveLength(1)
    expect(rooms.isAddressConnected('0xa')).toBe(true)
  })

  it('does not relay what a replaced session sends while it is still closing', async () => {
    const rooms = await createRooms()
    const first = join(rooms, '0xa')
    const bob = join(rooms, '0xb')
    const second = join(rooms, '0xa')
    const bobBefore = bob.sent.length
    const secondBefore = second.sent.length

    // `ws` still delivers frames to a socket that is closing.
    first.receive(peerUpdate(new Uint8Array([1])))

    expect(bob.sent).toHaveLength(bobBefore)
    expect(second.sent).toHaveLength(secondBefore)
  })

  it('does not add a client that disconnected before the handshake handed it over', async () => {
    const rooms = await createRooms()
    const alice = join(rooms, '0xa')
    const gone = new FakeSocket()
    gone.readyState = 3

    join(rooms, '0xb', gone)

    expect(rooms.isAddressConnected('0xb')).toBe(false)
    expect(alice.cases()).not.toContain('peerJoinMessage')
  })

  it('announces a peer that disconnects and forgets its address', async () => {
    const rooms = await createRooms()
    const alice = join(rooms, '0xa')
    const bob = join(rooms, '0xb')

    bob.emit('close')

    expect(alice.sent[alice.sent.length - 1].message).toEqual({
      $case: 'peerLeaveMessage',
      peerLeaveMessage: { alias: 2 }
    })
    expect(rooms.isAddressConnected('0xb')).toBe(false)
  })

  it('announces a peer whose socket errors, then closes, once', async () => {
    const rooms = await createRooms()
    const alice = join(rooms, '0xa')
    const bob = join(rooms, '0xb')

    bob.emit('error', new Error('ECONNRESET'))
    bob.emit('close')

    expect(alice.cases().filter((c) => c === 'peerLeaveMessage')).toHaveLength(1)
    expect(rooms.isAddressConnected('0xb')).toBe(false)
  })

  it('keeps a peer that sends bytes that are not a packet', async () => {
    const rooms = await createRooms()
    const alice = join(rooms, '0xa')

    alice.emit('message', Buffer.from([0xff, 0xff, 0xff]))

    expect(alice.closed).toBe(false)
    expect(rooms.isAddressConnected('0xa')).toBe(true)
  })

  it('keeps a peer that sends a packet other than a peer update, and relays nothing', async () => {
    const rooms = await createRooms()
    const alice = join(rooms, '0xa')
    const bob = join(rooms, '0xb')
    const bobBefore = bob.sent.length

    alice.receive({ message: { $case: 'peerLeaveMessage', peerLeaveMessage: { alias: 1 } } })

    expect(bob.sent).toHaveLength(bobBefore)
    expect(alice.closed).toBe(false)
    expect(rooms.isAddressConnected('0xa')).toBe(true)
  })

  it('drops an unreliable update to a peer whose send buffer is full, and still sends a reliable one', async () => {
    const rooms = await createRooms()
    const alice = join(rooms, '0xa')
    const bob = join(rooms, '0xb')
    bob.bufferedAmount = 1 // over the default WS_MAX_BUFFERED_AMOUNT of 0
    const bobBefore = bob.sent.length

    alice.receive(peerUpdate(new Uint8Array([1]), true))
    expect(bob.sent).toHaveLength(bobBefore)

    alice.receive(peerUpdate(new Uint8Array([2])))
    expect(bob.cases().slice(bobBefore)).toEqual(['peerUpdateMessage'])
  })

  it('drops every update to a paused peer', async () => {
    const rooms = await createRooms()
    const alice = join(rooms, '0xa')
    const bob = join(rooms, '0xb')
    bob.isPaused = true
    const bobBefore = bob.sent.length

    alice.receive(peerUpdate(new Uint8Array([1]), true))
    alice.receive(peerUpdate(new Uint8Array([2])))

    expect(bob.sent).toHaveLength(bobBefore)
  })
})
