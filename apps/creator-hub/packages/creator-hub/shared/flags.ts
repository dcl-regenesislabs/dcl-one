import gte from 'semver/functions/gte';

// @dcl/sdk bundles @dcl/sdk-commands, so they always share the same version number.
const MIN_MULTI_INSTANCE_SDK_COMMANDS_VERSION = '7.20.4';
const MIN_MCP_SDK_COMMANDS_VERSION = '7.25.0';
const MIN_UI_DESIGNER_SDK_COMMANDS_VERSION = '7.26.0';
// The Bevy editor starts `sdk-commands start --no-client --data-layer`; `--no-client` first
// shipped in 7.24.0, and older versions reject it.
export const MIN_BEVY_RENDERER_SDK_COMMANDS_VERSION = '7.24.0';

export function supportsMultiInstance(version: string | null | undefined): boolean {
  return !!version && gte(version, MIN_MULTI_INSTANCE_SDK_COMMANDS_VERSION);
}

export function supportsMcp(version: string | null | undefined): boolean {
  return !!version && gte(version, MIN_MCP_SDK_COMMANDS_VERSION);
}

export function supportsUiDesigner(version: string | null | undefined): boolean {
  return !!version && gte(version, MIN_UI_DESIGNER_SDK_COMMANDS_VERSION);
}

export function supportsBevyRenderer(version: string | null | undefined): boolean {
  return !!version && gte(version, MIN_BEVY_RENDERER_SDK_COMMANDS_VERSION);
}
