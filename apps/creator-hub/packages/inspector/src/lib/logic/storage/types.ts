// storage interface
export interface Storage {
  readFile(path: string): Promise<Buffer>;
  /** Up to `length` bytes from `offset`, fewer when the file ends first. */
  readFileRange?(path: string, offset: number, length: number): Promise<Buffer>;
  writeFile(path: string, content: Buffer): Promise<void>;
  exists(path: string): Promise<boolean>;
  delete(path: string): Promise<void>;
  rmdir(path: string): Promise<void>;
  list(path: string): Promise<{ name: string; isDirectory: boolean }[]>;
  stat(path: string): Promise<{ size: number }>;
}
