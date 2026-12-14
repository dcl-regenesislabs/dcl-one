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

  const buffers = clips.map((file) => readFileSync(join(dir, file)))
  if (buffers.every((b) => b.subarray(0, 42).toString().startsWith('version https://git-lfs.github.com/spec/v1'))) {
    t.diagnostic('Git LFS pointers only. Run with Git LFS assets to check the image references.')
    return
  }

  for (const [index, glb] of buffers.entries()) {
    const file = clips[index]
    assert.equal(glb.toString('ascii', 0, 4), 'glTF', file)
    assert.equal(glb.toString('ascii', 16, 20), 'JSON', file)
    const { images } = JSON.parse(glb.toString('utf8', 20, 20 + glb.readUInt32LE(12)))
    const paths = images.map((image: { uri: string; bufferView?: number }) => {
      assert.equal(image.bufferView, undefined, file)
      return image.uri
    })
    assert.deepEqual(paths.sort(), textures, file)
  }
})
