import React from 'react';

type Props = React.SVGProps<SVGSVGElement> & { size?: number | string };

// Glyphs of the Creators Tools design system that the shared icon set does not have. Each paints
// in currentColor, so the control that holds it sets the colour.

/**
 * Crops `@dcl/one-ui`'s editor/hide and editor/show to the eye, which sits small in their 24px
 * box, so it draws 10px wide in a 12px icon as the other row toggles do.
 */
export const EYE_GLYPH_VIEWBOX = '5 5 14 14';

/**
 * editor/locked: a closed padlock, for a locked entity. `@dcl/one-ui` files the same glyph as
 * `general/unlock`, so it is kept here beside its open partner rather than imported under the
 * opposite name.
 */
export const LockedIcon: React.FC<Props> = ({ size = 12, ...props }) => (
  <svg
    width={size}
    height={size}
    viewBox="0 0 12 12"
    fill="currentColor"
    aria-hidden="true"
    {...props}
  >
    <path d="M8.625 4.5H8.19643V3.64286C8.19643 2.46 7.23643 1.5 6.05357 1.5C4.87071 1.5 3.91071 2.46 3.91071 3.64286V4.5H3.48214C3.01071 4.5 2.625 4.88572 2.625 5.35714V9.64286C2.625 10.1143 3.01071 10.5 3.48214 10.5H8.625C9.09643 10.5 9.48214 10.1143 9.48214 9.64286V5.35714C9.48214 4.88572 9.09643 4.5 8.625 4.5ZM4.76786 3.64286C4.76786 2.93143 5.34214 2.35714 6.05357 2.35714C6.765 2.35714 7.33928 2.93143 7.33928 3.64286V4.5H4.76786V3.64286ZM8.19643 9.64286H3.91071C3.675 9.64286 3.48214 9.45 3.48214 9.21429V5.78572C3.48214 5.55 3.675 5.35714 3.91071 5.35714H8.19643C8.43214 5.35714 8.625 5.55 8.625 5.78572V9.21429C8.625 9.45 8.43214 9.64286 8.19643 9.64286Z" />
    <path d="M6.75 7.5C6.75 7.91422 6.41421 8.25 6 8.25C5.58579 8.25 5.25 7.91422 5.25 7.5C5.25 7.08579 5.58579 6.75 6 6.75C6.41421 6.75 6.75 7.08579 6.75 7.5Z" />
  </svg>
);

/** editor/unlock: an open padlock. */
export const UnlockIcon: React.FC<Props> = ({ size = 12, ...props }) => (
  <svg
    width={size}
    height={size}
    viewBox="0 0 12 12"
    fill="currentColor"
    aria-hidden="true"
    {...props}
  >
    <path d="M8.625 4.5H8.19643V3.64286C8.19643 2.46 7.23643 1.5 6.05357 1.5C5.07643 1.5 4.22357 2.16 3.97929 3.10714C3.91929 3.33857 4.05643 3.57 4.28786 3.63C4.515 3.69 4.75071 3.55286 4.81071 3.32143C4.95643 2.75571 5.46643 2.35714 6.05357 2.35714C6.76071 2.35714 7.33928 2.93571 7.33928 3.64286V4.5H3.48214C3.01071 4.5 2.625 4.88571 2.625 5.35714V9.64286C2.625 10.1143 3.01071 10.5 3.48214 10.5H8.625C9.09643 10.5 9.48214 10.1143 9.48214 9.64286V5.35714C9.48214 4.88571 9.09643 4.5 8.625 4.5ZM8.625 9.21429C8.625 9.45 8.43214 9.64286 8.19643 9.64286H3.91071C3.675 9.64286 3.48214 9.45 3.48214 9.21429V5.78571C3.48214 5.55 3.675 5.35714 3.91071 5.35714H8.19643C8.43214 5.35714 8.625 5.55 8.625 5.78571V9.21429Z" />
  </svg>
);

/** editor/scale-on: proportional scaling is on. */
export const ScaleOnIcon: React.FC<Props> = ({ size = 16, ...props }) => (
  <svg
    width={size}
    height={size}
    viewBox="0 0 16 16"
    fill="currentColor"
    aria-hidden="true"
    {...props}
  >
    <path d="M5.72848 5.02144L5.37492 5.375L4.99996 5.00004L5.35352 4.64648L5.72848 5.02144ZM7.22832 6.52128L6.87476 6.87484L6.12484 6.12492L6.4784 5.77136L7.22832 6.52128ZM8.72885 8.02181L8.37529 8.37537L7.62468 7.62476L7.97824 7.2712L8.72885 8.02181ZM10.2287 9.52165L9.87513 9.87521L9.12521 9.12529L9.47877 8.77173L10.2287 9.52165ZM11.3536 10.6465L11 11.0001L10.6251 10.6251L10.9786 10.2716L11.3536 10.6465Z" />
    <path d="M14.6667 1.33333V14.6667H1.33333V1.33333H14.6667ZM2.23609 13.7639H13.7639V2.23609H2.23609V13.7639ZM12.7847 9V12.7847H9V11.882H11.882V9H12.7847ZM7 3.21529V4.11805H4.11805V7H3.21529V3.21529H7Z" />
  </svg>
);

/** editor/scale-off: each axis scales on its own. */
export const ScaleOffIcon: React.FC<Props> = ({ size = 16, ...props }) => (
  <svg
    width={size}
    height={size}
    viewBox="0 0 16 16"
    fill="currentColor"
    aria-hidden="true"
    {...props}
  >
    <path d="M14.6667 1.33333V14.6667H1.33333V1.33333H14.6667ZM2.23609 13.7639H13.7639V2.23609H2.23609V13.7639ZM11.7847 8V11.7847H8V10.882H10.882V8H11.7847ZM8 4.21529V5.11805H5.11805V8H4.21529V4.21529H8Z" />
  </svg>
);

/**
 * general/arrow-down: the 10px chevron of fields and section headers. `@dcl/one-ui` ships only
 * the heavier `GeneralDownArrow`.
 */
export const ArrowDownIcon: React.FC<React.SVGProps<SVGSVGElement>> = props => (
  <svg
    width="10"
    height="10"
    viewBox="0 0 10 10"
    fill="none"
    aria-hidden="true"
    xmlns="http://www.w3.org/2000/svg"
    {...props}
  >
    <path
      fill="currentColor"
      d="M0.624532 3.25406L5 7.5L9.37547 3.25406C9.44134 3.19055 9.49362 3.11502 9.52929 3.03183C9.56497 2.94864 9.58333 2.85942 9.58333 2.76931C9.58333 2.6792 9.56497 2.58998 9.52929 2.50679C9.49362 2.42359 9.44134 2.34807 9.37547 2.28456C9.31054 2.22081 9.23321 2.1702 9.14798 2.13566C9.06275 2.10112 8.9713 2.08333 8.87894 2.08333C8.78657 2.08333 8.69512 2.10112 8.60989 2.13566C8.52466 2.1702 8.44734 2.22081 8.38241 2.28456L5 5.56684L1.61759 2.28456C1.55266 2.22081 1.47534 2.1702 1.39011 2.13566C1.30487 2.10112 1.21343 2.08333 1.12106 2.08333C1.0287 2.08333 0.937248 2.10112 0.852017 2.13566C0.766785 2.1702 0.689463 2.22081 0.624532 2.28456C0.558659 2.34807 0.506381 2.42359 0.470705 2.50679C0.435031 2.58998 0.416665 2.6792 0.416665 2.76931C0.416665 2.85942 0.435031 2.94863 0.470705 3.03183C0.50638 3.11502 0.558659 3.19055 0.624532 3.25406Z"
    />
  </svg>
);
