/**
 * The Creator Hub tooltip, the DCL-ONE Design System's `tooltip-light-regular`: spread it on every
 * `Tooltip`. The shared Tooltip has no light-regular surface, so its dark-bold surface draws the shape
 * and the rounded peak, and `tooltip-light-regular` (`ui3-bridge.css`) sets the Onix fill and regular
 * text. Dark-bold is the web and Explorer tooltip.
 */
export const LIGHT_REGULAR_TOOLTIP = {
  surface: 'dark-bold',
  tipClassName: 'tooltip-light-regular',
} as const;
