// A zip with its files stored, not compressed: the photos are JPEGs, which deflate no further. The
// photos stay blobs, parts of the zip's own blob, so this writer never copies their bytes into the JS
// heap. (The caller does read each one to compute its CRC, a few at a time, and lets that copy go.)

export interface ZipEntry {
  name: string
  data: Blob
  /** `crc32` of the bytes in `data`. */
  crc: number
  /** The file's time, in ms. */
  modified: number
}

/** Zip32 offsets and sizes end at 4 GiB; the caller stops adding photos before them. */
export const ZIP_MAX_BYTES = 0xffff_ffff - 0x1_0000
export const ZIP_MAX_ENTRIES = 0xffff

const LOCAL_HEADER = 30
const CENTRAL_HEADER = 46
const END_RECORD = 22
const UTF8_NAMES = 0x0800

const CRC_TABLE = (() => {
  const table = new Uint32Array(256)
  for (let n = 0; n < 256; n++) {
    let c = n
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1
    table[n] = c >>> 0
  }
  return table
})()

/** The IEEE CRC-32 a zip records, unsigned. */
export function crc32(bytes: Uint8Array): number {
  let c = 0xffffffff
  for (let i = 0; i < bytes.length; i++) c = CRC_TABLE[(c ^ bytes[i]) & 0xff] ^ (c >>> 8)
  return (c ^ 0xffffffff) >>> 0
}

/** MS-DOS time and date, in local time, with the year held to what the format can say. */
function dosDateTime(ms: number): { time: number; date: number } {
  const d = new Date(ms)
  const year = Math.min(2107, Math.max(1980, d.getFullYear()))
  return {
    time: (d.getHours() << 11) | (d.getMinutes() << 5) | (d.getSeconds() >> 1),
    date: ((year - 1980) << 9) | ((d.getMonth() + 1) << 5) | d.getDate()
  }
}

export function zipStore(entries: ZipEntry[]): Blob {
  if (entries.length > ZIP_MAX_ENTRIES) throw new Error(`a zip holds at most ${ZIP_MAX_ENTRIES} files`)
  const encoder = new TextEncoder()
  const parts: BlobPart[] = []
  const directory: ArrayBuffer[] = []
  let offset = 0
  for (const entry of entries) {
    const name = encoder.encode(entry.name)
    const { time, date } = dosDateTime(entry.modified)

    const local = new ArrayBuffer(LOCAL_HEADER + name.length)
    const lv = new DataView(local)
    lv.setUint32(0, 0x04034b50, true)
    lv.setUint16(4, 20, true) // version needed
    lv.setUint16(6, UTF8_NAMES, true)
    lv.setUint16(8, 0, true) // stored
    lv.setUint16(10, time, true)
    lv.setUint16(12, date, true)
    lv.setUint32(14, entry.crc, true)
    lv.setUint32(18, entry.data.size, true)
    lv.setUint32(22, entry.data.size, true)
    lv.setUint16(26, name.length, true)
    lv.setUint16(28, 0, true) // no extra field
    new Uint8Array(local, LOCAL_HEADER).set(name)

    const central = new ArrayBuffer(CENTRAL_HEADER + name.length)
    const cv = new DataView(central)
    cv.setUint32(0, 0x02014b50, true)
    cv.setUint16(4, 20, true) // made by
    cv.setUint16(6, 20, true) // version needed
    cv.setUint16(8, UTF8_NAMES, true)
    cv.setUint16(10, 0, true)
    cv.setUint16(12, time, true)
    cv.setUint16(14, date, true)
    cv.setUint32(16, entry.crc, true)
    cv.setUint32(20, entry.data.size, true)
    cv.setUint32(24, entry.data.size, true)
    cv.setUint16(28, name.length, true)
    // extra, comment, disk, internal and external attributes: 0
    cv.setUint32(42, offset, true)
    new Uint8Array(central, CENTRAL_HEADER).set(name)

    parts.push(local, entry.data)
    directory.push(central)
    offset += local.byteLength + entry.data.size
    if (offset > ZIP_MAX_BYTES) throw new Error('a zip holds at most 4 GiB')
  }
  const directorySize = directory.reduce((n, d) => n + d.byteLength, 0)
  const end = new ArrayBuffer(END_RECORD)
  const ev = new DataView(end)
  ev.setUint32(0, 0x06054b50, true)
  // disk numbers: 0
  ev.setUint16(8, entries.length, true)
  ev.setUint16(10, entries.length, true)
  ev.setUint32(12, directorySize, true)
  ev.setUint32(16, offset, true)
  // comment length: 0
  parts.push(...directory, end)
  return new Blob(parts, { type: 'application/zip' })
}
