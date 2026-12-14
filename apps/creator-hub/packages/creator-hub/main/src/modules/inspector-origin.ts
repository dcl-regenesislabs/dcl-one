let inspectorOrigin: string | null = null;

/** Records the origin the inspector server is listening on, or `null` once it stops. */
export function setInspectorOrigin(origin: string | null): void {
  inspectorOrigin = origin;
}

/** Whether `origin` is the running inspector server's own origin. */
export function isInspectorOrigin(origin: string): boolean {
  return inspectorOrigin !== null && origin === inspectorOrigin;
}
