import { openCast } from '@dcl/sdk/cast';
import type {
  Cast,
  CastError,
  Code,
  Command,
  Following,
  Key,
  State,
  StreamKey,
} from '@dcl/sdk/cast';
import { ask, closeSharePresentation, closeShowcase, showKey } from './actions';

type Promotion =
  | { bot: string; tag: 'pending'; tries: number }
  | { bot: string; tag: 'retry'; at: number; tries: number }
  | { bot: string; tag: 'stopped' };

let handle: Cast<'owner'> | undefined;
let generation = 0;
let promotion: Promotion | undefined;
const closeHooks = new Set<() => void>();

/**
 * The panel's one handle on the scene's stream and Cast. The owner role reads the stream key; the
 * server still decides what this admin may do. Only the admin follower opens it.
 */
export const cast = (): Cast<'owner'> => {
  if (!handle) {
    generation += 1;
    handle = openCast('owner');
  }
  return handle;
};

/** Non-zero attachment generation while the shared Cast handle is open; `0` while detached. */
export const castGeneration = (): number => (handle ? generation : 0);

/** Non-creating read of the shared Cast state; returns `undefined` while no handle is open. */
export const castState = (): State | undefined => handle?.state;

/** Returns the live `following` state only while `gen` still matches the current attachment. */
export function activeCast(gen: number): Following | undefined {
  if (!handle || gen === 0 || gen !== generation) return undefined;
  return handle.state.tag === 'following' ? handle.state : undefined;
}

/** Sends a command only while the shared Cast handle is open. */
export function sendCast(cmd: Command<'owner'>): void {
  handle?.send(cmd);
}

/** Registers a teardown callback run whenever `closeCast()` closes the shared handle. */
export function onCastClose(fn: () => void): () => void {
  closeHooks.add(fn);
  return () => closeHooks.delete(fn);
}

/** Closes the shared Cast handle, resets its promotion guard, and tears down open Cast modals. */
export function closeCast(): void {
  handle?.close();
  handle = undefined;
  generation += 1;
  promotion = undefined;
  ask(undefined);
  showKey(undefined);
  closeSharePresentation();
  closeShowcase();
  for (const fn of closeHooks) fn();
}

const DAY = 86_400_000;
const two = (n: number) => String(Math.floor(n)).padStart(2, '0');

/** The one expiry text of a key: the nearest day from one day up, the clock below. */
export function expiresIn(endsAt: number, now: number): string {
  const left = Math.max(0, endsAt - now);
  const days = Math.round(left / DAY);
  if (left >= DAY) return `${days} ${days === 1 ? 'day' : 'days'}`;
  return `${two(left / 3_600_000)}:${two((left / 60_000) % 60)}:${two((left / 1_000) % 60)}`;
}

// A refusal carries the server's words; these codes have none.
const SAY: Partial<Record<Code, string>> = {
  preview: 'Try again in Genesis/World. LocalPreview not supported.',
  busy: 'Wait for the last request to end.',
  timeout: 'The server did not answer. Try again.',
  unavailable: 'The server is not available. Try again.',
  noKey: 'Get a stream key first.',
};
const NOTICE: Partial<Record<Key['tag'], string>> = {
  revoked: 'The stream key was revoked.',
  expired: 'The stream key expired.',
  replaced: 'Another admin made a new stream key.',
};
const KEY = ['key', 'generate', 'reset', 'revoke', 'link'];

/** The words of the last refusal of one of `of`, while none of them is in flight. */
export function refusal(s: State | undefined, of: readonly string[]): string {
  if (!s) return '';
  const error: CastError | undefined =
    s.tag === 'unavailable'
      ? s.error
      : s.tag === 'following' && !(s.write && of.includes(s.write.of))
        ? s.error
        : undefined;
  return error && (s.tag === 'unavailable' || of.includes(error.of))
    ? error.message || SAY[error.code] || error.code
    : '';
}

/** What the Stream and Cast sections show of the key; `off` where the realm has no streaming. */
export type KeyView = { notice: string; error: string } & (
  | { tag: 'loading' | 'off' | 'none' }
  | { tag: 'key'; key: StreamKey; expires: string; soon: boolean }
);

export function keyView(s: State | undefined = castState()): KeyView {
  const error = refusal(s, KEY);
  if (!s || s.tag !== 'following')
    return { tag: s?.tag === 'unavailable' ? 'off' : 'loading', notice: '', error };
  const notice = NOTICE[s.key.tag] ?? '';
  if ((s.write && KEY.includes(s.write.of)) || (s.key.tag === 'unknown' && !error))
    return { tag: 'loading', notice, error };
  if (!('key' in s.key)) return { tag: 'none', notice, error };
  const { key } = s.key;
  return {
    tag: 'key',
    key,
    expires: expiresIn(key.endsAt, s.now),
    soon: s.key.tag === 'expiring',
    notice,
    error,
  };
}

/**
 * The presentation bot obeys presenters only, and `@dcl/sdk/cast` never promotes a wallet on its
 * own: promote this admin once per presentation while they are not yet listed.
 */
export function ensurePresenter(s: State | undefined = castState()): void {
  if (!handle) return;
  if (!s || s.tag !== 'following' || s.show.tag === 'none') {
    promotion = undefined;
    return;
  }
  const bot =
    s.stream.tag === 'live' && s.stream.source.kind === 'presentation'
      ? s.stream.source.identity
      : undefined;
  if (!bot || !s.me) return;
  if (promotion && promotion.bot !== bot) promotion = undefined;
  if (s.presenters.includes(s.me)) {
    promotion = { bot, tag: 'stopped' };
    return;
  }
  if (s.write?.of === 'promote') {
    promotion = {
      bot,
      tag: 'pending',
      tries: promotion?.tag === 'pending' ? promotion.tries : 0,
    };
    return;
  }
  if (s.write) return;
  if (promotion?.tag === 'pending') {
    if (s.error?.of === 'promote') {
      if (s.error.retry.tag === 'at' || s.error.code === 'timeout') {
        const retryAt = s.error.retry.tag === 'at' ? s.error.retry.ms : s.now + 2_000;
        const extra =
          promotion.tries === 0 ? 0 : Math.min(2_000 * (2 ** promotion.tries - 1), 60_000);
        promotion = {
          bot,
          tag: 'retry',
          at: retryAt + extra,
          tries: promotion.tries + 1,
        };
      } else {
        promotion = { bot, tag: 'stopped' };
        return;
      }
    } else {
      promotion = undefined;
    }
  }
  if (promotion?.tag === 'stopped') return;
  if (promotion?.tag === 'retry' && s.now < promotion.at) return;
  if (handle.state.tag !== 'following' || handle.state.write) return;
  const tries = promotion?.tag === 'retry' ? promotion.tries : 0;
  promotion = { bot, tag: 'pending', tries };
  sendCast({ do: 'promote', who: s.me });
}

/** What each confirmation says and sends. */
export const ASK = {
  reset: {
    title: 'Are you sure you want to reset your Stream Key?',
    text: 'Active streams using this stream key will be disconnected.',
    label: 'Reset',
    cmd: { do: 'reset' },
  },
  revoke: {
    title: 'Revoke the stream key?',
    text: 'The stream stops, and the key and the Cast links stop working.',
    label: 'Revoke',
    cmd: { do: 'revoke' },
  },
  room: {
    title: 'Reset the Cast room?',
    text: 'The stream key and both links change. Active streams will be disconnected.',
    label: 'Reset',
    cmd: { do: 'reset' },
  },
} as const;
