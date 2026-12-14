// The only globals the core may use beyond ES: the ones every Shop host has (browsers, the Explorer's
// CEF and node), each as narrow as its use. library/shop/tsconfig.json compiles the core with these and
// ES alone, so anything else a host offers (window, document, fetch, storage, WebSocket...) fails to
// compile. Hosts that type-check the core with their own lib (the /play web host) do not include this file.

declare var console: { warn(...data: unknown[]): void };
declare var TextEncoder: { new (): { encode(input?: string): Uint8Array } };
// WHATWG URL: the client serializes a query with URLSearchParams (its encoding is the wire format) and signs the path
// URL parses; browse and search read, update and clear URL filters; the card widget's page is checked for its scheme,
// host and user info before it is framed. Never fetch: the host's transport makes every request.
declare var URL: {
  new (
    url: string,
    base?: string,
  ): {
    readonly pathname: string;
    readonly protocol: string;
    readonly hostname: string;
    readonly username: string;
    readonly password: string;
  };
};
declare var URLSearchParams: {
  new (init?: string): {
    append(name: string, value: string): void;
    set(name: string, value: string): void;
    sort(): void;
    get(name: string): string | null;
    getAll(name: string): string[];
    has(name: string): boolean;
    delete(name: string): void;
    toString(): string;
    [Symbol.iterator](): IterableIterator<[name: string, value: string]>;
  };
};
// A caller's signal: handed on to the host's transport as it came, and asked only whether it has aborted (a read that
// answers after its caller aborted is refused as an abort). Never built, read for more or replaced.
declare interface AbortSignal {
  readonly aborted: boolean;
}
// That refusal, as fetch makes it: an Error named "AbortError". Only constructed, never inspected.
declare var DOMException: { new (message?: string, name?: string): Error };
