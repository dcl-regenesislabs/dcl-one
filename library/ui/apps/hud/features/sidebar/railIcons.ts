// The navigation glyphs the design and the shared icon set both lack, drawn here as 32x32 SVGs
// and handed to IconButton as `art` (data URIs): the portable-experiences bolt, and Create (the
// System row's cube and plus, drawn in the rail's outline style).

const svg = (body: string): string =>
  `data:image/svg+xml,${encodeURIComponent(`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32" fill="none">${body}</svg>`)}`

const INK = '#fcfcfc'

export const boltArt = svg(
  `<path d="M17.6 3.2 7.4 16.9h6.3v10.2l10.9-13.9h-7V3.2Z" stroke="${INK}" stroke-width="2" stroke-linejoin="round"/>`
)

const CUBE = 'M14 8.6 23 13.6v10l-9 5-9-5v-10Z'
const CUBE_EDGES = 'M5 13.6 14 18.6l9-5M14 18.6v10'
const PLUS = 'M25.6 2.8v7.4M21.9 6.5h7.4'

export const createArt = svg(
  `<path d="${CUBE}" stroke="${INK}" stroke-width="2" stroke-linejoin="round"/>` +
    `<path d="${CUBE_EDGES}" stroke="${INK}" stroke-width="2" stroke-linejoin="round"/>` +
    `<path d="${PLUS}" stroke="${INK}" stroke-width="2" stroke-linecap="round"/>`
)
