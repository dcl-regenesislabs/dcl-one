import React from 'react';

import { AssetIframe } from './AssetIframe';
import { AssetImage } from './AssetImage';
import { AssetLink } from './AssetLink';
import { AssetVideo } from './AssetVideo';

// Tags written in the markdown keep their original casing, so every check below works on
// the lowercased name. Anything not listed here is not rendered.
const COMPONENTS: Record<string, React.ElementType> = {
  a: AssetLink,
  img: AssetImage,
  video: AssetVideo,
  iframe: AssetIframe,
};

const TAGS = new Set([
  'a',
  'b',
  'blockquote',
  'br',
  'caption',
  'code',
  'dd',
  'del',
  'details',
  'div',
  'dl',
  'dt',
  'em',
  'footer',
  'h1',
  'h2',
  'h3',
  'h4',
  'h5',
  'h6',
  'header',
  'hr',
  'i',
  'iframe',
  'img',
  'input',
  'kbd',
  'li',
  'mark',
  'ol',
  'p',
  'pre',
  's',
  'section',
  'small',
  'span',
  'strong',
  'sub',
  'summary',
  'sup',
  'table',
  'tbody',
  'td',
  'tfoot',
  'th',
  'thead',
  'tr',
  'u',
  'ul',
  'video',
]);

// Keys are lowercased attribute names; values are the React prop names.
const ATTRIBUTES: Record<string, string> = {
  key: 'key',
  title: 'title',
  style: 'style',
  alt: 'alt',
  width: 'width',
  height: 'height',
  start: 'start',
  colspan: 'colSpan',
  rowspan: 'rowSpan',
  href: 'href',
  src: 'src',
  checked: 'checked',
  readonly: 'readOnly',
  type: 'type',
};

const URL_ATTRIBUTES: Record<string, string> = {
  a: 'href',
  img: 'src',
  video: 'src',
  iframe: 'src',
};

/**
 * Returns the value for a link or media address, or '' when it must not be used. Absolute
 * URLs must be https; anything that is not an absolute URL is a scene file path, so a value
 * that a browser reads as another host (`//host`, `\\host`) is refused.
 */
export function sanitizeUrl(value: unknown): string {
  if (typeof value !== 'string' || !value) return '';
  if (/^[\\/]{2}/.test(value.replace(/[\t\n\r]/g, '').trimStart())) return '';
  try {
    const url = new URL(value);
    return url.protocol === 'https:' ? url.href : '';
  } catch {
    return value;
  }
}

export function sanitizeProps(
  tag: string,
  props: Record<string, unknown> | null | undefined,
): Record<string, unknown> {
  const result: Record<string, unknown> = {};
  if (!props) return result;
  const urlProp = URL_ATTRIBUTES[tag];
  for (const [name, value] of Object.entries(props)) {
    const prop = ATTRIBUTES[name.toLowerCase()];
    if (!prop) continue;
    if (prop === 'href' || prop === 'src') {
      if (prop !== urlProp) continue;
      const url = sanitizeUrl(value);
      if (url) result[prop] = url;
      continue;
    }
    if (prop === 'type' && (tag !== 'input' || value !== 'checkbox')) continue;
    if (prop === 'style') {
      const textAlign = (value as { textAlign?: unknown } | null)?.textAlign;
      if (typeof textAlign === 'string') result.style = { textAlign };
      continue;
    }
    if (!['string', 'number', 'boolean'].includes(typeof value)) continue;
    result[prop] = value;
  }
  if (tag === 'input') result.readOnly = true;
  return result;
}

/** `createElement` for markdown-to-jsx: renders allowed tags only, with allowed props only. */
export function createSafeElement(
  type: unknown,
  props: object | null,
  ...children: React.ReactNode[]
): React.ReactElement | null {
  if (typeof type !== 'string') return null;
  const tag = type.toLowerCase();
  if (!TAGS.has(tag)) return null;
  const attributes = props as Record<string, unknown> | null;
  if (tag === 'input' && attributes?.type !== 'checkbox') return null;
  const element = COMPONENTS[tag] ?? tag;
  return React.createElement(element, sanitizeProps(tag, attributes), ...children);
}

/** `sanitizer` for markdown-to-jsx: applies the URL rule to link and media attributes. */
export function sanitizeAttribute(value: string, _tag: string, attribute: string): string {
  const name = attribute.toLowerCase();
  return name === 'href' || name === 'src' ? sanitizeUrl(value) : value;
}
