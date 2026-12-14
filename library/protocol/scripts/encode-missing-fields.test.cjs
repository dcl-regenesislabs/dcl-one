'use strict'

// Runs after scripts/generate.sh: the encoders must take a message that lacks fields, as code
// built against an older version of this package sends.

const { test } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const { guardSource } = require('./guard-encoders.cjs')

const OUT_JS = path.join(__dirname, '..', 'out-js')

function modules(dir) {
  return fs.readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const full = path.join(dir, entry.name)
    if (entry.isDirectory()) return modules(full)
    return entry.name.endsWith('.gen.js') ? [full] : []
  })
}

function messageTypes() {
  const types = []
  for (const file of modules(OUT_JS)) {
    for (const [name, value] of Object.entries(require(file))) {
      if (value && typeof value.encode === 'function' && typeof value.fromPartial === 'function') {
        types.push({ name: `${path.relative(OUT_JS, file)} ${name}`, type: value })
      }
    }
  }
  return types
}

test('every encoder writes an empty message for an object without fields', () => {
  const types = messageTypes()
  assert.ok(types.length > 500, `found only ${types.length} message types`)
  for (const { name, type } of types) {
    let bytes
    assert.doesNotThrow(() => {
      bytes = type.encode({}).finish()
    }, name)
    assert.deepEqual(bytes, type.encode(type.fromPartial({})).finish(), name)
  }
})

test('a peer update built without recipients is relayed to the whole room', () => {
  const { WsPacket } = require(path.join(OUT_JS, 'decentraland/kernel/comms/rfc5/ws_comms.gen.js'))
  const body = new Uint8Array([1, 2, 3])
  const packet = { message: { $case: 'peerUpdateMessage', peerUpdateMessage: { fromAlias: 7, body, unreliable: true } } }

  const decoded = WsPacket.decode(WsPacket.encode(packet).finish()).message.peerUpdateMessage

  assert.deepEqual({ ...decoded, body: new Uint8Array(decoded.body) }, { fromAlias: 7, body, unreliable: true, recipients: [] })
})

test('a message with every field set encodes as before', () => {
  const { WsPacket } = require(path.join(OUT_JS, 'decentraland/kernel/comms/rfc5/ws_comms.gen.js'))
  const peerUpdateMessage = { fromAlias: 7, body: new Uint8Array([1]), unreliable: false, recipients: ['0xabc'] }

  const packet = { message: { $case: 'peerUpdateMessage', peerUpdateMessage } }
  const decoded = WsPacket.decode(WsPacket.encode(packet).finish()).message.peerUpdateMessage

  assert.deepEqual({ ...decoded, body: new Uint8Array(decoded.body) }, peerUpdateMessage)
})

test('only the top-level field statements of an encoder are guarded', () => {
  const source = [
    '',
    '  export function encode(message: M, writer: _m0.Writer = _m0.Writer.create()): _m0.Writer {',
    '    if (message.name !== "") {',
    '      writer.uint32(10).string(message.name);',
    '    }',
    '    if (message.count !== 0) {',
    '      writer.uint32(16).int32(message.count);',
    '    }',
    '    if (message.data.length !== 0) {',
    '      writer.uint32(26).bytes(message.data);',
    '    }',
    '    for (const v of message.tags) {',
    '      writer.uint32(34).string(v!);',
    '    }',
    '    Object.entries(message.labels).forEach(([key, value]) => {',
    '      M_LabelsEntry.encode({ key: key as any, value }, writer.uint32(42).fork()).ldelim();',
    '    });',
    '    if (message.child !== undefined) {',
    '      Child.encode(message.child, writer.uint32(50).fork()).ldelim();',
    '    }',
    '    return writer;',
    '  }',
    '',
    '  export function fromJSON(object: any): M {',
    '    if (message.name !== "") {',
    '  }'
  ].join('\n')

  const guarded = guardSource(source).split('\n')

  assert.equal(guarded[2], '    if (message.name !== undefined && message.name !== "") {')
  assert.equal(guarded[5], '    if (message.count !== undefined && message.count !== 0) {')
  assert.equal(guarded[8], '    if (message.data !== undefined && message.data.length !== 0) {')
  assert.equal(guarded[11], '    for (const v of message.tags ?? []) {')
  assert.equal(guarded[14], '    Object.entries(message.labels ?? {}).forEach(([key, value]) => {')
  assert.equal(guarded[17], '    if (message.child !== undefined) {')
  assert.equal(guarded[24], '    if (message.name !== "") {')
})
