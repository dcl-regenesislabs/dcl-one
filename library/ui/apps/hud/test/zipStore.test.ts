import { describe, expect, it } from 'vitest'
import { ZIP_MAX_ENTRIES, crc32, zipStore, type ZipEntry } from '../features/gallery/zipStore'

const bytes = (text: string): Uint8Array<ArrayBuffer> => new TextEncoder().encode(text)
const entry = (name: string, text: string, modified = 0): ZipEntry => {
  const data = bytes(text)
  return { name, data: new Blob([data]), crc: crc32(data), modified }
}

interface Parsed {
  name: string
  flags: number
  method: number
  time: number
  date: number
  crc: number
  size: number
  offset: number
}

/** Reads a zip back by hand: the end record, then the central directory it points to. */
async function parse(zip: Blob): Promise<{ files: Parsed[]; raw: Uint8Array; localName: (offset: number) => string }> {
  const raw = new Uint8Array(await zip.arrayBuffer())
  const view = new DataView(raw.buffer)
  const end = raw.length - 22
  expect(view.getUint32(end, true)).toBe(0x06054b50)
  const count = view.getUint16(end + 10, true)
  expect(view.getUint16(end + 8, true)).toBe(count)
  const directorySize = view.getUint32(end + 12, true)
  const directoryAt = view.getUint32(end + 16, true)
  expect(directoryAt + directorySize).toBe(end)
  const files: Parsed[] = []
  let at = directoryAt
  for (let i = 0; i < count; i++) {
    expect(view.getUint32(at, true)).toBe(0x02014b50)
    const nameLength = view.getUint16(at + 28, true)
    files.push({
      name: new TextDecoder().decode(raw.subarray(at + 46, at + 46 + nameLength)),
      flags: view.getUint16(at + 8, true),
      method: view.getUint16(at + 10, true),
      time: view.getUint16(at + 12, true),
      date: view.getUint16(at + 14, true),
      crc: view.getUint32(at + 16, true),
      size: view.getUint32(at + 24, true),
      offset: view.getUint32(at + 42, true)
    })
    at += 46 + nameLength
  }
  const localName = (offset: number): string => {
    expect(view.getUint32(offset, true)).toBe(0x04034b50)
    return new TextDecoder().decode(raw.subarray(offset + 30, offset + 30 + view.getUint16(offset + 26, true)))
  }
  return { files, raw, localName }
}

describe('crc32', () => {
  it('matches the reference value', () => {
    expect(crc32(bytes('123456789'))).toBe(0xcbf43926)
    expect(crc32(new Uint8Array())).toBe(0)
  })
})

describe('zipStore', () => {
  it('writes a local header, the bytes and a directory entry for each file', async () => {
    const zip = zipStore([entry('a.jpg', 'first photo'), entry('é ü.jpg', 'second')])
    expect(zip.type).toBe('application/zip')
    const { files, raw, localName } = await parse(zip)
    expect(files.map((f) => f.name)).toEqual(['a.jpg', 'é ü.jpg'])
    expect(files.map((f) => localName(f.offset))).toEqual(['a.jpg', 'é ü.jpg'])
    expect(files[0].offset).toBe(0)
    // 30 bytes of header and the name, then the bytes themselves.
    expect(files[1].offset).toBe(30 + 'a.jpg'.length + 'first photo'.length)
    expect(files.map((f) => f.size)).toEqual(['first photo'.length, 'second'.length])
    expect(files.map((f) => f.crc)).toEqual([crc32(bytes('first photo')), crc32(bytes('second'))])
    // Stored, with the flag that says the names are UTF-8.
    expect(files.every((f) => f.method === 0 && f.flags === 0x0800)).toBe(true)
    expect(raw.length).toBeGreaterThan(files[1].offset)
  })

  it('stores the bytes unchanged', async () => {
    const photo = Uint8Array.from({ length: 1000 }, (_, i) => (i * 7) % 256)
    const { files, raw, localName } = await parse(zipStore([entry('x.jpg', 'x'), { name: 'p.jpg', data: new Blob([photo]), crc: crc32(photo), modified: 0 }]))
    const at = files[1].offset + 30 + localName(files[1].offset).length
    expect([...raw.subarray(at, at + photo.length)]).toEqual([...photo])
  })

  it("writes the photo's time as the file time", async () => {
    const taken = new Date(2024, 1, 7, 13, 45, 10)
    const { files } = await parse(zipStore([entry('a.jpg', 'a', taken.getTime())]))
    expect(files[0].time).toBe((13 << 11) | (45 << 5) | (10 >> 1))
    expect(files[0].date).toBe(((2024 - 1980) << 9) | (2 << 5) | 7)
  })

  it('holds a time before 1980 to the first year a zip can say', async () => {
    const { files } = await parse(zipStore([entry('a.jpg', 'a', new Date(1970, 0, 1).getTime())]))
    expect(files[0].date >> 9).toBe(0)
  })

  it('refuses more entries than a zip can count', () => {
    const one = entry('a.jpg', 'a')
    expect(() => zipStore(Array.from({ length: ZIP_MAX_ENTRIES + 1 }, () => one))).toThrow(/at most/)
  })
})
