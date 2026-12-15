// node:fs for the Sites server on a host with no disk: the docs mirror's text is read from memory, the rest from the host.
import fs from "node:fs";
import { Readable } from "node:stream";
import data, { DOCS_DIR } from "./built.mts";

function docsText(file: unknown): string | undefined {
  const name = String(file);
  return name.startsWith(`${DOCS_DIR}/`) ? data.docs[name.slice(DOCS_DIR.length + 1)] : undefined;
}

export function memoryFs(real: typeof fs, text: (file: unknown) => string | undefined): typeof fs {
  return {
    ...real,
    statSync: ((file: fs.PathLike, ...rest: unknown[]) => {
      const found = text(file);
      if (found === undefined) return (real.statSync as (...args: unknown[]) => unknown)(file, ...rest);
      return { size: Buffer.byteLength(found), mtimeMs: 0, isFile: () => true, isDirectory: () => false };
    }) as typeof fs.statSync,
    readFileSync: ((file: fs.PathOrFileDescriptor, options?: unknown) => {
      const found = text(file);
      if (found === undefined) return (real.readFileSync as (...args: unknown[]) => unknown)(file, options);
      const encoding = typeof options === "string" ? (options as BufferEncoding) : (options as { encoding?: BufferEncoding } | undefined)?.encoding;
      return encoding ? Buffer.from(found).toString(encoding) : Buffer.from(found);
    }) as typeof fs.readFileSync,
    createReadStream: ((file: fs.PathLike, ...rest: unknown[]) => {
      const found = text(file);
      if (found === undefined) return (real.createReadStream as (...args: unknown[]) => unknown)(file, ...rest);
      return Readable.from([Buffer.from(found)]);
    }) as typeof fs.createReadStream,
  };
}

export default memoryFs(fs, docsText);
