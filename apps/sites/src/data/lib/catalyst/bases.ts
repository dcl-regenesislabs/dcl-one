// The ONE base URL contract. CATALYST_URL names the v2 node the SSR process
// reads; every other service base derives from it as a path prefix the node
// mounts (src/main.rs). The old per-service env names stay as overrides.

export const DEFAULT_CATALYST_URL = "http://127.0.0.1:5210";

export const WORLDS_PREFIX = "/worlds-content-server";
export const SOCIAL_PREFIX = "/social-api";
export const NOTIFICATIONS_PREFIX = "/notifications";
export const MARKET_PREFIX = "/marketplace-api";
export const DEFAULT_PLAY_PATH = "/play";

export type BaseEnv = Record<string, string | undefined>;

export function processEnv(): BaseEnv {
  return typeof process !== "undefined" && process.env ? process.env : {};
}

function trimSlash(value: string): string {
  return value.replace(/\/$/, "");
}

function envValue(env: BaseEnv, name: string): string | undefined {
  const v = env[name];
  return v && v.trim() !== "" ? v.trim() : undefined;
}

function browserBase(): string | undefined {
  if (typeof window === "undefined") return undefined;
  const w = window as Window & { __CATALYST_BASE__?: string };
  return w.__CATALYST_BASE__ ?? window.location?.origin ?? undefined;
}

/** The node the SSR process reads (server) or the page origin (browser). */
export function catalystUrl(override?: string, env: BaseEnv = processEnv()): string {
  if (override) return trimSlash(override);
  if (typeof window === "undefined") {
    return trimSlash(envValue(env, "CATALYST_URL") ?? DEFAULT_CATALYST_URL);
  }
  return trimSlash(browserBase() ?? envValue(env, "CATALYST_URL") ?? DEFAULT_CATALYST_URL);
}

/** The same node as browsers reach it: links, thumbnails, window.__CATALYST_BASE__. */
export function publicCatalystUrl(env: BaseEnv = processEnv()): string {
  return trimSlash(envValue(env, "PUBLIC_CATALYST_URL") ?? catalystUrl(undefined, env));
}

/** Set only when PUBLIC_CATALYST_URL differs from the page origin. */
export function browserCatalystBase(env: BaseEnv = processEnv()): string {
  return trimSlash(envValue(env, "PUBLIC_CATALYST_URL") ?? "");
}

/** An absolute URL of this site for a page's public address (canonical, share links): under
 * PUBLIC_CATALYST_URL when set, else the request's origin. */
export function publicPageUrl(request: Request, pathname: string, env: BaseEnv = processEnv()): string {
  return `${browserCatalystBase(env) || new URL(request.url).origin}${pathname}`;
}

export function worldsUrl(override?: string, env: BaseEnv = processEnv()): string {
  return trimSlash(
    override ?? envValue(env, "WORLDS_URL") ?? `${catalystUrl(undefined, env)}${WORLDS_PREFIX}`,
  );
}

export function worldsContentServerUrl(override?: string, env: BaseEnv = processEnv()): string {
  return trimSlash(
    override ?? envValue(env, "WORLDS_CONTENT_SERVER_URL") ?? worldsUrl(undefined, env),
  );
}

/**
 * The host of the Explorer launcher installers that /download and the home page offer and /download_success
 * starts, from deployment config: the node serves no installer, so no default points at another operator's
 * binaries; unset, the pages offer none and /download_success answers 404.
 */
export function explorerInstallersUrl(env: BaseEnv = processEnv()): string | null {
  const v = envValue(env, "EXPLORER_INSTALLERS_URL");
  return v ? trimSlash(v) : null;
}

/**
 * The JSON of the Explorer's download counts per platform, from deployment config:
 * unset, the hero shows its fallback total and /download no total.
 */
export function downloadCountsUrl(env: BaseEnv = processEnv()): string | null {
  return envValue(env, "DOWNLOAD_COUNTS_URL") ?? null;
}

export function communitiesUrl(env: BaseEnv = processEnv()): string {
  return trimSlash(
    envValue(env, "COMMUNITIES_URL") ?? `${catalystUrl(undefined, env)}${SOCIAL_PREFIX}`,
  );
}

/**
 * The blog's CMS (cms-server, the Contentful cache decentraland/sites reads), as the full
 * `<origin>/spaces/<space>/environments/<environment>` base; undefined when unset, and the blog
 * then answers 503.
 */
export function blogCmsUrl(env: BaseEnv = processEnv()): string | undefined {
  // TODO(cms-migration): point BLOG_CMS_URL at the in-tree catalyst CMS area once cms-server is migrated into dcl-one; today it is the external cms-server.
  const value = envValue(env, "BLOG_CMS_URL");
  return value ? trimSlash(value) : undefined;
}

/**
 * The base of every URL a browser follows to this site: PUBLIC_CATALYST_URL
 * (server) or window.__CATALYST_BASE__ (browser) when the public origin is
 * configured, else empty, so the URL is relative to the page origin. Never
 * CATALYST_URL, which may be an address only the server reaches.
 */
export function siteBase(env: BaseEnv = processEnv()): string {
  if (typeof window === "undefined") return browserCatalystBase(env);
  const w = window as Window & { __CATALYST_BASE__?: string };
  return trimSlash(w.__CATALYST_BASE__ ?? "");
}

/**
 * A path of this site as a link, under `siteBase`. Both sides agree, so SSR
 * and hydration render the same href.
 */
export function siteUrl(path: string, env: BaseEnv = processEnv()): string {
  const p = path.startsWith("/") ? path : `/${path}`;
  return `${siteBase(env)}${p}`;
}

/**
 * The explorer entry every jump-in link targets: BEVY_PLAY_URL (default /play;
 * a path on this origin, or an absolute URL) with the launch parameters.
 * `playUrl({ position: "-3,-2" })` -> `/play/?position=-3%2C-2`.
 * An absolute URL on another origin still works as a link, but a dcl-one /play
 * may be framed only by its own origin (routes/lib/play-framing.ts), so the
 * pages that frame BEVY_PLAY_URL (Place detail's watcher, the scene editor)
 * show an empty frame for one.
 */
export function playUrl(
  params?: Record<string, string | undefined> | URLSearchParams,
  env: BaseEnv = processEnv(),
): string {
  const configured = envValue(env, "BEVY_PLAY_URL") ?? DEFAULT_PLAY_PATH;
  const base = /^https?:\/\//.test(configured)
    ? `${trimSlash(configured)}/`
    : `${siteUrl(trimSlash(configured), env)}/`;
  const search =
    params instanceof URLSearchParams
      ? params
      : new URLSearchParams(
          Object.entries(params ?? {}).filter((kv): kv is [string, string] => kv[1] !== undefined),
        );
  const qs = search.toString();
  return qs ? `${base}?${qs}` : base;
}
