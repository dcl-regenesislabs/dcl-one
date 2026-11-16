// The rewrite of a deployed scene's javascript onto the interpreter guest's native core
// (wasm-guests/scene-preprocess), for the `sceneRewrite` page parameter: the scene's own copy
// of the SDK's engine is found by what was learnt of each SDK, and a library that works with
// the guest's core is put in its place. A bundle of no SDK the tables know is run as it is.

const encoder = new TextEncoder();
const decoder = new TextDecoder();

// `rewriter` is what the page hands each worker: the rewrite's compiled module, the tables as
// one text and the library. Answers with the source to run and what to say of it. The module
// is instantiated for the one scene and let go, so what it needed is the page's again.
export function rewriteScene(rewriter, source) {
  const started = performance.now();
  const took = () => `${Math.round(performance.now() - started)} ms`;
  const { exports } = new WebAssembly.Instance(rewriter.module, {});
  const put = (text) => {
    const bytes = encoder.encode(text);
    const ptr = exports.alloc(bytes.length);
    new Uint8Array(exports.memory.buffer, ptr >>> 0, bytes.length).set(bytes);
    return [ptr, bytes.length];
  };
  const read = (ptr, len) =>
    decoder.decode(new Uint8Array(exports.memory.buffer, ptr >>> 0, len >>> 0));
  const said = () => read(exports.said_ptr(), exports.said_len());

  if (exports.open(...put(rewriter.tables), ...put(rewriter.library)) !== 0) {
    return { source, said: `cannot be rewritten: ${said()}` };
  }
  if (exports.rewrite(...put(source)) !== 0) {
    return { source, said: `${said()} (${took()})` };
  }
  const rewritten = said();
  const versions = read(exports.versions_ptr(), exports.versions_len());
  return {
    source: rewritten,
    said: `rewritten onto the native core in ${took()}, as sdk ${versions} (${source.length} -> ${rewritten.length} characters)`,
  };
}
