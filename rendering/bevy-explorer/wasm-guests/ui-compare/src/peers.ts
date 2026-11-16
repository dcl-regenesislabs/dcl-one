// What a scene does while a transport's send is being waited for, for the one case that does
// anything then (`changedWhileSending` in `cases/authoritative.ts`). Nothing calls it in this
// scene as it stands, whose only transport when a case starts is the engine's. The scratch
// copy that `tests/retrofit.rs` plays with a transport for peers ahead of the engine's has
// that transport call it, each time it is sent a tick's messages.
export const whileSending: { changes?: () => void } = {}
