// The panel's glyphs. Add, Close, WarningError and Search are the SVGs of the Avatar Shape
// Component Figma file (Creator Tools), at the size it draws them. FillNone, Reload and Emotes,
// which that file doesn't draw, are the DCL-ONE Design System's as `library/ui/foundations/icons`
// ports them (`editor/fill-none`, `general/reload`, `navbar/emotes`); the inspector is published
// on its own and doesn't depend on `@dcl/one-ui`, so they are copied, and `designIcons.spec.ts`
// checks the copies stay the same. Every glyph is drawn in `currentColor`.
import type { SVGProps } from 'react';

type IconProps = SVGProps<SVGSVGElement> & { size?: number | string };

/** Library component each library glyph is copied from, for the spec. */
export const DESIGN_ICON_SOURCES = {
  FillNone: ['editor.tsx', 'EditorFillNone'],
  Reload: ['general.tsx', 'GeneralReload'],
  Emotes: ['navbar.tsx', 'NavbarEmotes'],
} as const;

/** Figma `general/add, 16px`. */
export const Add = ({ size = '1em', ...props }: IconProps) => (
  <svg
    width={size}
    height={size}
    viewBox="0 0 16 16"
    fill="none"
    aria-hidden="true"
    {...props}
  >
    <path
      fill="currentColor"
      d="M8.61914 1.66667V7.38086H14.3333V8.61914H8.61914V14.3333H7.38086V8.61914H1.66667V7.38086H7.38086V1.66667H8.61914Z"
    />
  </svg>
);

/** Figma `close-button icon, 12px`. */
export const Close = ({ size = '1em', ...props }: IconProps) => (
  <svg
    width={size}
    height={size}
    viewBox="0 0 12 12"
    fill="none"
    aria-hidden="true"
    {...props}
  >
    <path
      fill="currentColor"
      d="M7.96972 2.96973C8.26261 2.67683 8.73737 2.67683 9.03026 2.96973C9.32316 3.26262 9.32316 3.73738 9.03026 4.03027L7.06054 6L9.03026 7.96973C9.32316 8.26262 9.32316 8.73738 9.03026 9.03027C8.73737 9.32317 8.26261 9.32317 7.96972 9.03027L5.99999 7.06055L4.03027 9.03027C3.73738 9.32317 3.26262 9.32317 2.96972 9.03027C2.67683 8.73738 2.67683 8.26262 2.96972 7.96973L4.93945 6L2.96972 4.03027C2.67683 3.73738 2.67683 3.26262 2.96972 2.96973C3.26262 2.67683 3.73738 2.67683 4.03027 2.96973L5.99999 4.93945L7.96972 2.96973Z"
    />
  </svg>
);

/** Figma `general/warning-error, 10px`. */
export const WarningError = ({ size = '1em', ...props }: IconProps) => (
  <svg
    width={size}
    height={size}
    viewBox="0 0 10 10"
    fill="none"
    aria-hidden="true"
    {...props}
  >
    <path
      fill="currentColor"
      d="M3.955 1.34256C4.4251 0.557466 5.54202 0.532937 6.05258 1.26891L6.10018 1.34256L9.69516 7.3472C10.1938 8.18035 9.59361 9.23929 8.62256 9.23929H1.43262C0.461583 9.23929 -0.13866 8.18035 0.360033 7.3472L3.955 1.34256ZM5.38526 1.77062C5.2235 1.50049 4.83169 1.50049 4.66993 1.77062L1.07496 7.77526C0.919254 8.03555 1.08528 8.36199 1.37322 8.40188L1.43262 8.40595H8.62256L8.68197 8.40188C8.9507 8.36465 9.11318 8.07784 9.00709 7.82815L8.98023 7.77526L5.38526 1.77062Z"
    />
    <path
      fill="currentColor"
      d="M5.39388 5.57053C5.39388 5.74864 5.24949 5.89303 5.07138 5.89303C4.89327 5.89303 4.74888 5.74864 4.74888 5.57053V3.84145C4.74888 3.66334 4.89327 3.51895 5.07138 3.51895C5.24949 3.51895 5.39388 3.66334 5.39388 3.84145V5.57053Z"
    />
    <path
      fill="currentColor"
      d="M4.74888 5.57053C4.74888 5.73746 4.8757 5.87482 5.03825 5.8914L5.07138 5.89303C5.24949 5.89303 5.39388 5.74864 5.39388 5.57053V3.84145L5.39225 3.80848C5.37683 3.65664 5.25603 3.53614 5.10417 3.5208L5.07138 3.51895C4.90448 3.51904 4.76708 3.64591 4.75057 3.80848L4.74888 3.84145V5.57053ZM4.54061 3.84144C4.54062 3.54833 4.77812 3.31052 5.07121 3.31043C5.36437 3.31043 5.60221 3.54827 5.60221 3.84144V5.57036C5.60221 5.86353 5.36438 6.10136 5.07121 6.10136C4.77812 6.10127 4.54061 5.86347 4.54061 5.57036V3.84144Z"
    />
    <path
      fill="currentColor"
      d="M5.39272 7.00134C5.39272 6.82323 5.24833 6.67884 5.07022 6.67884C4.89211 6.67884 4.74772 6.82323 4.74772 7.00134C4.74772 7.17945 4.89211 7.32384 5.07022 7.32384C5.24833 7.32384 5.39272 7.17945 5.39272 7.00134Z"
    />
    <path
      fill="currentColor"
      d="M5.39272 7.00134C5.39272 7.16827 5.2659 7.30563 5.10335 7.32221L5.07022 7.32384C4.89211 7.32384 4.74772 7.17945 4.74772 7.00134L4.74935 6.96821C4.76483 6.81644 4.88562 6.69586 5.03743 6.68053L5.07022 6.67884C5.23707 6.67893 5.37445 6.80572 5.39103 6.96821L5.39272 7.00134ZM5.60099 7.00117C5.6009 6.70813 5.36343 6.47066 5.07039 6.47057C4.77728 6.47057 4.53948 6.70808 4.53939 7.00117C4.53939 7.29434 4.77722 7.53217 5.07039 7.53217C5.36348 7.53208 5.60099 7.29428 5.60099 7.00117Z"
    />
  </svg>
);

/** Figma `general/search, 17px`. */
export const Search = ({ size = '1em', ...props }: IconProps) => (
  <svg
    width={size}
    height={size}
    viewBox="0 0 17 17"
    fill="none"
    aria-hidden="true"
    {...props}
  >
    <path
      fill="currentColor"
      fillRule="evenodd"
      clipRule="evenodd"
      d="M7.80343 0.715942C11.0127 0.878691 13.5649 3.53271 13.5649 6.78243L13.5566 7.09509C13.4827 8.55105 12.8947 9.87036 11.9725 10.8789L15.8822 14.7885C16.1588 15.0652 16.1588 15.5142 15.8822 15.7909C15.6056 16.0672 15.1571 16.0673 14.8805 15.7909L10.9736 11.884C10.9485 11.8588 10.9264 11.8315 10.9058 11.8037C9.93253 12.4671 8.75751 12.8565 7.49076 12.8565L7.1781 12.8482C4.07237 12.6908 1.58177 10.2008 1.42428 7.09509L1.41667 6.78243C1.41667 3.42783 4.13616 0.708333 7.49076 0.708333L7.80343 0.715942ZM7.49076 2.125C4.91856 2.125 2.83333 4.21023 2.83333 6.78243C2.83336 9.35461 4.91858 11.4399 7.49076 11.4399C10.0629 11.4398 12.1482 9.35459 12.1482 6.78243C12.1482 4.21025 10.0629 2.12503 7.49076 2.125Z"
    />
  </svg>
);

export const FillNone = ({ size = '1em', ...props }: IconProps) => (
  <svg
    width={size}
    height={size}
    viewBox="0 0 16 16"
    fill="none"
    aria-hidden="true"
    {...props}
  >
    <path
      fill="currentColor"
      d="M11.477 4.107a.291.291 0 1 1 .412.412l-7.37 7.37a.291.291 0 1 1-.412-.412z"
    />
    <path
      fill="currentColor"
      d="M12.822 7.999a4.825 4.825 0 1 0-9.65 0 4.825 4.825 0 0 0 9.65 0m1.167 0a5.991 5.991 0 1 1-11.982-.002 5.991 5.991 0 0 1 11.982.002"
    />
  </svg>
);

export const Reload = ({ size = '1em', ...props }: IconProps) => (
  <svg
    width={size}
    height={size}
    viewBox="0 0 24 24"
    fill="none"
    aria-hidden="true"
    {...props}
  >
    <path
      fill="currentColor"
      d="M2.5 12.352c0-5.296 4.13-9.648 9.296-9.648 3.03 0 5.712 1.505 7.403 3.814a.833.833 0 0 1-1.343.983c-1.402-1.912-3.6-3.132-6.06-3.132-4.183 0-7.63 3.542-7.63 7.983s3.447 7.983 7.63 7.983 7.629-3.542 7.629-7.983a.833.833 0 0 1 1.665 0c0 5.296-4.13 9.648-9.294 9.648C6.63 22 2.5 17.648 2.5 12.352"
    />
    <path
      fill="currentColor"
      d="M14.658 6.97c-.45 0-.816.38-.816.85 0 .468.365.849.815.849h4.772a.8.8 0 0 0 .576-.25.87.87 0 0 0 .239-.6v-4.97c0-.469-.365-.849-.815-.849s-.816.38-.816.85v4.12z"
    />
  </svg>
);

export const Emotes = ({ size = '1em', ...props }: IconProps) => (
  <svg
    width={size}
    height={size}
    viewBox="0 0 36 36"
    fill="none"
    aria-hidden="true"
    {...props}
  >
    <path
      stroke="currentColor"
      strokeLinejoin="round"
      strokeWidth="2"
      d="M11.338 5.147c1.037-.409 2.2.06 2.676 1.041l.086.204.006.018 1.011 2.96a3.344 3.344 0 0 0 6.024.65l2.013-3.325.027-.04a2.09 2.09 0 0 1 1.73-.922c1.685 0 2.675 1.893 1.714 3.277l-4.033 5.806.524 4.462q.015.125 0 .248l-1.212 9.09a2.16 2.16 0 0 1-4.288-.53l.615-5.423-3.205 2.328-.526 3.684a2.116 2.116 0 1 1-4.18-.657L11.18 23l.036-.142c.045-.138.12-.266.22-.373l3.106-3.315-4.395-11.283v-.001a2.113 2.113 0 0 1 1.19-2.739Z"
    />
    <circle
      cx="18.225"
      cy="8.307"
      r="2.625"
      stroke="currentColor"
      strokeLinejoin="round"
    />
  </svg>
);
