/**
 * Reading the inspected scene's `/scene_logs` for runtime errors (#1448).
 *
 * The SDK wraps `main()` and each system in a try/catch that `console.error`s the
 * throw, so a scene error is a log entry the engine's console shim writes as
 * `ERROR <args>`. The two runtimes write the arguments differently: the desktop
 * runtime JSON-encodes each string (`ERROR "Warning: …" "" "…"`), the web runtime
 * writes it as is (`ERROR Warning: …`). Both forms must read the same here.
 *
 * Pure and SDK-free so the inspector's unit tests can import it
 * (`src/lib/renderer/bevy/agent-scene-errors.spec.ts`); this project has no test
 * runner of its own.
 */

/** A scene error in a `/scene_logs` line, keyed on its seq. An engine without the log
 * cursor writes `[<ts>] SceneError|SystemError: <message>` with no seq; that entry is
 * keyed on the whole line. `s`: a message may carry a `\r`, which `.` alone does not match. */
export function sceneError(line: string): { key: string; message: string } | undefined {
  const entry = line.match(/^(\d+) \[[\d.]+\] \[scene\] error (.*)$/s);
  if (entry) return { key: entry[1], message: entry[2] };
  const older = line.match(/^\[[\d.]+\]\s+(?:SceneError|SystemError):\s*(.*)$/s);
  return older ? { key: line, message: older[1] } : undefined;
}

/** Whether an error entry is a framework development warning rather than a failure.
 * React (and react-ecs) log their warnings through `console.error`, so they arrive as
 * error entries (for example "Each child in a list should have a unique key prop").
 * The scene keeps running after one, so it must not stop the scene. A real error never
 * starts with the framework's "Warning:" tag. The tag may follow the opening quote the
 * desktop runtime puts around a string argument. */
export function isDevWarning(message: string): boolean {
  return /^"?Warning:/i.test(message.replace(/^ERROR\s+/, '').trim());
}

/** Turn a raw log message into a short, single-line summary for the toast, or '' if
 * the engine gave us nothing usable (the host then shows a generic detail). */
export function cleanErrorMessage(raw: string): string {
  // `console.error(...)` prefixes every entry with "ERROR " (the engine's console
  // shim) — drop it. The value may inline a stack as escaped or real `\n`; keep the
  // first line only, and cap the length.
  const withoutPrefix = raw.replace(/^ERROR\s+/, '');
  let firstLine = withoutPrefix.split('\\n')[0].split('\n')[0].trim();
  // The web runtime serializes objects with JSON.stringify, so a thrown Error (no
  // enumerable keys) can collapse to "{}" — useless as a message. Treat contentless
  // blobs as empty so the host falls back to a generic detail.
  if (/^(\{\s*\}|\[\s*\]|null|""|'')$/.test(firstLine)) return '';
  // The desktop runtime JSON-encodes a string argument, wrapping it in quotes; unwrap it.
  const quoted = firstLine.match(/^"(.*)"$/);
  if (quoted) firstLine = quoted[1];
  return firstLine.length > 200 ? `${firstLine.slice(0, 197)}...` : firstLine;
}
