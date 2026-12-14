# ui-nodes

The user interface's node layer, a crate with no dependencies and nothing of JavaScript or
React in it: the interpreter guest renders a JavaScript scene's interface through it, and a
Rust scene's would be rendered through it too.

- `src/lib.rs`: the UI entities as a tree of nodes. It is told what a renderer is told (make a
  node, here are its props, put it under that node before this sibling, remove it), writes
  `parent` and `rightOf` from where a node is, and passes on only the components whose bytes
  changed.
- `src/props.rs`: what the SDK's UI components take, as types: lengths with their units, sides
  and corners, the choices, colours, textures, a text's, an input's and a dropdown's settings,
  a button's variant, and what is known of the screen (`Env`: the scale factor, the canvas,
  the two areas).
- `src/write.rs`, `src/wire.rs`: those props as the six UI components' bytes, written directly
  and as the SDK's generated encoders write them, with the SDK's defaults, the scale factor on
  pixels and font sizes, `vw` and `vh` from the canvas, a button's colours and an area's
  position.

```bash
cargo test
cargo build --release --target wasm32-unknown-unknown
```

The tests run natively. Each expected value in them is what the SDK's TypeScript sent for the
same props, taken from a run of `../scenes/ui-compare` in V8.
