import type { AiSharingConsentByWallet, AiSharingPendingByWallet } from './ai-sharing';
import type { AnalyticsWatchlistByWallet } from './analytics-watchlist';
export enum DEPENDENCY_UPDATE_STRATEGY {
  AUTO_UPDATE = 'auto_update',
  NOTIFY = 'notify',
  DO_NOTHING = 'do_nothing',
}

export const DEFAULT_DEPENDENCY_UPDATE_STRATEGY = DEPENDENCY_UPDATE_STRATEGY.NOTIFY;

export enum PREVIEW_CLIENT {
  // The Decentraland Desktop (Unity) client, launched via `decentraland://` deep-link.
  DESKTOP = 'desktop',
  // The Bevy web client, opened in the browser via `sdk-commands start --bevy-web`.
  BEVY_WEB = 'bevy_web',
}

export const DEFAULT_PREVIEW_CLIENT = PREVIEW_CLIENT.DESKTOP;

export type PreviewOptions = {
  debugger: boolean;
  skipAuthScreen: boolean;
  enableLandscapeTerrains: boolean;
  openNewInstance: boolean;
  multiInstance: boolean;
  mcp: boolean;
  showWarnings: boolean;
  // Unity explorer opt-out from the local asset bundles it builds by default in Local Scene
  // Development (desktop preview only).
  loadRawGltfs: boolean;
  client: PREVIEW_CLIENT;
};

export enum RENDERER {
  // The built-in Babylon.js renderer.
  BABYLON = 'babylon',
  // The Bevy engine renderer (default). Editing runs against a headless sdk-commands realm
  // + the super-user editor-agent portable experience.
  BEVY = 'bevy',
}

export const DEFAULT_RENDERER = RENDERER.BEVY;

export type AppSettings = {
  scenesPath: string;
  dependencyUpdateStrategy: DEPENDENCY_UPDATE_STRATEGY;
  previewOptions: PreviewOptions;
  // Marker for the one-time `previewOptions.debugger` promotion (the toolbar's "Open Debug
  // Console" checkbox was removed, so this is now the only way an existing install gets it
  // turned on) — see `promoteDebugConsoleSetting`.
  debugConsolePromoted?: boolean;
  // Which engine the inspector uses to render the scene in the editor viewport.
  renderer: RENDERER;
  // Marker for the one-time switch of existing installs to the Bevy renderer — see
  // `promoteBevyRenderer`.
  bevyRendererPromoted?: boolean;
  aiAssistant: boolean;
  aiAssistantPromoted?: boolean;
  // Marker for the one-time move of `scenesPath` off the hidden app data folder — see
  // `promoteScenesPath`.
  scenesPathPromoted?: boolean;
  // Opt-in: let AI agents running OUTSIDE the app (Claude Code in a terminal or VS Code,
  // Codex, Claude Desktop…) use the Creator Hub MCP server. While on, its URL + token are shown
  // in settings and written to the app data folder as `mcp-server.json` and into the open scene
  // as `.mcp.json` (see main/src/modules/mcp-discovery.ts). An agent can ask for it, but only the creator can turn
  // it on. Independent of `aiAssistant`: the in-app assistant has its own access either way.
  // Off by default.
  exposeMcpServer: boolean;
  // Opt-in: let the AI assistant bill against the API key in your environment
  // (ANTHROPIC_API_KEY / OPENAI_API_KEY) instead of your signed-in CLI subscription. Off by
  // default — the assistant strips those keys to force subscription billing. Base-URL
  // overrides are always stripped regardless (they could redirect the OAuth token).
  useApiKeyFromEnv: boolean;
  // The creator ticked "don't show this again" on the Optimize tools disclosure. Per machine;
  // the install screen still says when tools are being downloaded.
  optimizerConsentAcknowledged?: boolean;
  // The creator has seen the session recorder's explanation (what Record captures) once; the
  // Record button starts right away from then on. Per machine.
  recordingConsentAcknowledged?: boolean;
  // Dev/QA only: point the inspector's smart-item catalog at the development CDN
  // (builder-items.decentraland.zone) instead of production, so assets uploaded from a PR via
  // `/upload-assets` can be tested before merge. The toggle is shown and honored ONLY in
  // non-production builds (`!import.meta.env.PROD`); a production release ignores it entirely.
  useDevAssetCatalog?: boolean;
  // Run the app against dcl.dev (the `dcl-one` environment) instead of production, as
  // `--env=dcl-one` does. Read once at startup (`applyEnvSetting`), so a change needs a restart;
  // an `--env` launch argument wins over it. Not in DEFAULT_CONFIG: absent reads as off.
  useDclOneEnv?: boolean;
  // Opt-in sharing of AI assistant conversations, per wallet. Deliberately NOT in
  // DEFAULT_CONFIG: a wallet with no entry was never asked, which is what shows the consent card.
  aiDataSharing?: AiSharingConsentByWallet;
  // Erasures and ratings for the sharing service that haven't reached it yet, per wallet.
  aiSharingPending?: AiSharingPendingByWallet;
  // Places pinned to the Analytics watchlist, per wallet. Not in DEFAULT_CONFIG: absent reads as
  // no pins (`watchlistFor`). Written only by `setAnalyticsWatchlist`, like the AI sharing keys.
  analyticsWatchlist?: AnalyticsWatchlistByWallet;
};

/** If the app is still running this long after the install cleanup, the install did not happen. */
export const SKIP_CLEANUP_REARM_MS = 5000;

export interface ReleaseNotes {
  version: string;
  content: string;
}
