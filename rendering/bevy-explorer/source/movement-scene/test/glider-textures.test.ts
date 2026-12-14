import assert from 'node:assert/strict'
import { readdirSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import { test } from 'node:test'

test('gliding clips share the same four texture files', (t) => {
  const dir = join('assets', 'animations')
  const files = readdirSync(dir)
  const clips = files.filter((file) => /^Gliding_.*\.glb$/.test(file))
  const textures = files.filter((file) => /^glider-.*\.png$/.test(file)).sort()
  assert.equal(clips.length, 7)
  assert.equal(textures.length, 4)

  const assets = [...clips, ...textures].map((file) => ({ file, bytes: readFileSync(join(dir, file)) }))
  const pointer = Buffer.from('version https://git-lfs.github.com/spec/v1')
  const missing = assets.filter(({ bytes }) => bytes.subarray(0, pointer.length).equals(pointer))
  if (!process.env.CI && missing.length === assets.length) {
    t.diagnostic('Git LFS pointers only. Run with Git LFS assets to check the image references.')
    return
  }
  assert.equal(missing.length, 0, `Fetch Git LFS content for ${missing.map(({ file }) => file).join(', ')}`)

  for (const { file, bytes } of assets) {
    if (file.endsWith('.png')) {
      assert.equal(bytes.readUInt32BE(0), 0x89504e47, file)
      continue
    }
    assert.equal(bytes.toString('ascii', 0, 4), 'glTF', file)
    assert.equal(bytes.toString('ascii', 16, 20), 'JSON', file)
    const { images } = JSON.parse(bytes.toString('utf8', 20, 20 + bytes.readUInt32LE(12)))
    const paths = images.map((image: { uri: string; bufferView?: number }) => {
      assert.equal(image.bufferView, undefined, file)
      return image.uri
    })
    assert.deepEqual(paths.sort(), textures, file)
  }
})
