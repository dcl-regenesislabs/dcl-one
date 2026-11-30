// Only the Trigger Area has a box/sphere placeholder that follows its `shape` param. Its editor
// placeholder is a static glb that can't react to the script at edit time, so the editor swaps
// the Placeholder src to the box or sphere model (both ship in the smart item, so both are in
// the scene). Matched on the file name like the placed copy (…/TriggerArea.tsx), so a renamed
// copy counts.
const TRIGGER_AREA_SCRIPT = /(^|\/)TriggerArea\.tsx$/i;

export const isTriggerAreaScript = (path: string): boolean => TRIGGER_AREA_SCRIPT.test(path);

export function triggerAreaPlaceholderSrc(src: string, shape: unknown): string {
  const file = shape === 'sphere' ? 'trigger-area-sphere.glb' : 'trigger-area.glb';
  return src.replace(/[^/]+\.glb$/i, file);
}
