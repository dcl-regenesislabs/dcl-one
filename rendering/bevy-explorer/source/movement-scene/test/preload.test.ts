import assert from 'node:assert/strict'
import { existsSync, readdirSync } from 'node:fs'
import { join, relative, sep } from 'node:path'
import { test } from 'node:test'
import { PRELOAD_ASSETS } from '../src/index'

// The tests run from the scene's directory (`pnpm test`).
const SCENE = process.cwd()

function files(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((entry) =>
    entry.isDirectory() ? files(join(dir, entry.name)) : [join(dir, entry.name)])
}

const scenePath = (file: string) => relative(SCENE, file).split(sep).join('/')

// The audio files the engine's AssetLoad holds.
const AUDIO = /\.(wav|mp3|ogg|oga|spx|flac)$/i

test('the preload list holds every sound the scene ships, so the engine keeps each loaded', () => {
  assert.ok(existsSync(join(SCENE, 'scene.json')), `the tests run from the scene's directory, not ${SCENE}`)
  const sounds = files(join(SCENE, 'assets')).map(scenePath).filter((file) => AUDIO.test(file))
  assert.ok(sounds.length > 0)
  assert.deepEqual(sounds.filter((sound) => !PRELOAD_ASSETS.includes(sound)), [])
})

test('every preloaded file is in the scene', () => {
  assert.deepEqual(PRELOAD_ASSETS.filter((file) => !existsSync(join(SCENE, file))), [])
})
