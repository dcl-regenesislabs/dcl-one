// Numeric helpers the movement scene's modules share.

// `value` moved toward `target` by at most `maxDelta`, landing on it when it is that close.
export function moveTowards(value: number, target: number, maxDelta: number): number {
  return Math.abs(target - value) <= maxDelta ? target : value + Math.sign(target - value) * maxDelta;
}
