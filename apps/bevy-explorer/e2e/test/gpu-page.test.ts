import assert from 'node:assert/strict'
import { test } from 'node:test'
import { adapterVerified, gpuPageFilled } from '../scripts/gpu-page.ts'

// chrome://gpu as a probe read it in CI before the GPU process answered: the headings are there,
// every section still says it is loading, and no adapter is listed yet.
const LOADING = [
  'GPU Internals', 'Graphics Feature Status', '=======================',
  'Version Information', '===================', '... loading ...',
  'Driver Information', '==================', '... loading ...',
  'Dawn Info', 'Log Messages', '============'
].join('\n')

const FILLED = [
  'GPU Internals', 'Graphics Feature Status', '=======================',
  'WebGPU: Hardware accelerated', 'Driver Information', '==================',
  'GPU0 VENDOR= 0x1414, DEVICE=0x008c [Microsoft Basic Render Driver], LUID={0,47098} *ACTIVE*',
  'GPU1 VENDOR= 0x10de, DEVICE=0x1eb8 [NVIDIA Tesla T4], LUID={0,47535}',
  'Dawn Info', 'Log Messages', '============'
].join('\n')

test('a chrome://gpu page whose sections are still loading is not filled in, though its Dawn Info heading shows', () => {
  assert.equal(gpuPageFilled(LOADING), false)
})

test('a chrome://gpu page with the GPU process answer and its adapters is filled in', () => {
  assert.equal(gpuPageFilled(FILLED), true)
})

test('a page before the feature status renders is not filled in', () => {
  assert.equal(gpuPageFilled('GPU Internals\nDawn Info'), false)
})

const NVIDIA = '0x10de'
const BASIC = { vendor: '0x1414', active: false }
const ON_T4 = 'adapter vendor=nvidia architecture=turing device= description= fallback=false'

test('WebGPU on the active NVIDIA adapter, not the fallback one, is verified', () => {
  assert.equal(adapterVerified([BASIC, { vendor: NVIDIA, active: true }], ON_T4, NVIDIA), true)
})

test('NVIDIA listed while WebGPU stays on the fallback adapter is not verified', () => {
  const warp = 'adapter vendor=microsoft architecture= device= description=Microsoft Basic Render Driver fallback=true'
  // chrome://gpu marks NVIDIA active, but WebGPU answered from the software adapter
  assert.equal(adapterVerified([BASIC, { vendor: NVIDIA, active: true }], warp, NVIDIA), false)
  // NVIDIA listed but not active: the retry with its LUID did not take
  assert.equal(adapterVerified([{ ...BASIC, active: true }, { vendor: NVIDIA, active: false }], ON_T4, NVIDIA), false)
})

test('a WebGPU answer that is no hardware adapter of the vendor is not verified', () => {
  const gpus = [{ vendor: NVIDIA, active: true }]
  for (const answer of [
    'no adapter',
    'navigator.gpu is absent',
    'no answer: the browser did not answer',
    'adapter vendor=nvidia architecture=turing device= description= fallback=undefined',
    'adapter vendor=intel architecture=gen-12 device= description= fallback=false'
  ]) {
    assert.equal(adapterVerified(gpus, answer, NVIDIA), false, answer)
  }
})
