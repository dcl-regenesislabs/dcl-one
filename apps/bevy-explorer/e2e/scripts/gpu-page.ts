// When chrome://gpu has filled itself in. The page renders its headings (Graphics Feature Status,
// Dawn Info, ...) at once and shows "... loading ..." under each until the GPU process answers,
// which can take seconds on a cold start; the adapter lines (`LUID=`, Windows) come last.

/** True once chrome://gpu shows the GPU process's answer: its sections, none still loading. */
export function gpuPageFilled(text: string): boolean {
  return /Graphics Feature Status/.test(text) && /LUID=|Dawn Info/.test(text) && !/\.\.\. loading \.\.\./.test(text)
}

/** The `GPUAdapter.info.vendor` names of the PCI vendor ids. */
const VENDOR_NAMES: Record<string, string> = { '0x10de': 'nvidia', '0x1002': 'amd', '0x8086': 'intel' }

/** True when WebGPU runs on the hardware of `vendor` (a PCI id such as `0x10de`): chrome://gpu
 *  marks an adapter of that vendor active, and the page's adapter answer (`adapter vendor=...
 *  fallback=...`) is a hardware adapter of that vendor, when the vendor has a known name. Any
 *  other answer (no adapter, an error, the fallback adapter, another vendor) is false. */
export function adapterVerified(gpus: { vendor: string; active: boolean }[], answer: string, vendor: string): boolean {
  if (!gpus.some((gpu) => gpu.vendor === vendor && gpu.active)) return false
  const match = /^adapter vendor=(\S*) .* fallback=(\S+)$/.exec(answer)
  if (!match || match[2] !== 'false') return false
  const name = VENDOR_NAMES[vendor]
  return name === undefined || match[1]!.toLowerCase() === name
}
