// The SDK's entity container starts numbering a scene's entities after DCL_MAX_COMPOSITE_ENTITY,
// a name its build replaces with a number (esbuild `define`): the last entity the scene's
// composites use. A library is built once for every scene, so here the name is this variable
// instead (esbuild `inject`, in build-lib.js), set from the bundle's config before an engine
// is made.
export let DCL_MAX_COMPOSITE_ENTITY = 0

export function startAfter(maxCompositeEntity: number) {
  DCL_MAX_COMPOSITE_ENTITY = maxCompositeEntity
}
