import { Color4 } from '@dcl/sdk/math';
import type { UiTransformProps } from '@dcl/react-ecs';
import { getAssetsUrl } from '../../constants';
import { COLORS } from '../../theme';
import {
  getModalStyles,
  getModalBackgrounds,
  getModalColors,
  getPaginationColor,
} from '../../ModerationControl/styles/UsersListStyles';

export const getDclCastColors = () => ({
  white: COLORS.textPrimary,
  black: COLORS.black,
  gray: COLORS.textSecondary,
  lightGray: COLORS.textSecondary,
  success: COLORS.success,
  danger: COLORS.danger,
  darkGray: COLORS.textDisabled,
});

export const getDclCastBackgrounds = () => ({
  success: { color: COLORS.success },
  elevated: { color: COLORS.surfaceElevated },
  iconStretch: {
    textureMode: 'stretch' as const,
  },
});

// ── Speaker Showcase ───────────────────────────────────────────────────

export const SHOWCASE_DROPDOWN_COLORS = {
  idle: COLORS.textSecondary,
  hover: COLORS.primary,
  active: COLORS.textPrimary,
  hoverBg: COLORS.surfaceElevated,
  transparentBg: COLORS.transparent,
};

export const SHOWCASE_PAGE_INDICATOR_COLOR = COLORS.textSecondary;

export const getSpeakerShowcaseStyles = (): Record<string, UiTransformProps> => {
  const base = getModalStyles();
  return {
    ...base,
    userRow: { ...base.userRow, height: 36, margin: { top: 2, bottom: 2 } },
    personIcon: { ...base.personIcon, width: 20, height: 20 },
    personIconContainer: { ...base.personIconContainer, margin: { right: 8 } },
    pagination: { ...base.pagination, margin: { top: 12 }, padding: { left: 8, right: 8 } },
    starIcon: { width: 16, height: 16, margin: { right: 4 } },
    dropdownWrapper: { width: 200, height: 32 },
    dropdownTransform: { height: 32, width: 180, borderWidth: 0, borderColor: Color4.Clear() },
    rowCenter: { flexDirection: 'row', alignItems: 'center' },
    toggleRow: {
      flexDirection: 'row',
      alignItems: 'center',
      alignSelf: 'flex-start',
      justifyContent: 'space-between',
      width: '100%',
      borderWidth: 1,
      borderColor: Color4.White(),
      borderRadius: 8,
      padding: 8,
      margin: { bottom: 12 },
    },
    toggleButton: {
      height: 42,
      alignItems: 'center',
      justifyContent: 'center',
      padding: { left: 12, right: 12 },
    },
  };
};

export const getShowcaseColors = () => getModalColors();

// Cache texture backgrounds at module level so object references stay stable
// across re-renders — prevents the engine from re-downloading/re-processing images.
let _showcaseIconBackgrounds:
  | {
      showcase: { textureMode: 'stretch'; texture: { src: string } };
      star: { textureMode: 'stretch'; texture: { src: string } };
    }
  | undefined;

export function getShowcaseIconBackgrounds() {
  if (!_showcaseIconBackgrounds) {
    _showcaseIconBackgrounds = {
      showcase: {
        textureMode: 'stretch',
        texture: {
          src: `${getAssetsUrl()}/icons/admin-panel-verified-user.png`,
        },
      },
      star: {
        textureMode: 'stretch',
        texture: { src: `${getAssetsUrl()}/icons/star.png` },
      },
    };
  }
  return _showcaseIconBackgrounds;
}

export function getShowcaseBackgrounds() {
  return getModalBackgrounds();
}

export { getPaginationColor };
