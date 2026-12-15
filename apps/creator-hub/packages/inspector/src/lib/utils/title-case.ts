import React from 'react';

// Connecting words stay lowercase unless they open the label.
const MINOR_WORDS = new Set([
  'a',
  'an',
  'and',
  'as',
  'at',
  'but',
  'by',
  'for',
  'from',
  'in',
  'into',
  'nor',
  'of',
  'off',
  'on',
  'onto',
  'or',
  'per',
  'so',
  'than',
  'the',
  'to',
  'up',
  'via',
  'vs',
  'with',
  'yet',
]);

// Only plain lowercase words change: names such as `onMouseDown`, units in brackets, numbers
// and anything already capitalised are kept as written.
const PLAIN_WORD = /^[a-z][a-z'’-]*$/;

function capitalise(word: string, isFirst: boolean): string {
  if (!PLAIN_WORD.test(word)) return word;
  if (!isFirst && MINOR_WORDS.has(word)) return word;
  return word.charAt(0).toUpperCase() + word.slice(1);
}

/** Title Case for UI labels: every word starts with a capital, except connecting words. */
export function toTitleCase(text: string): string {
  let isFirst = true;
  return text.replace(/\S+/g, word => {
    const result = capitalise(word, isFirst);
    isFirst = false;
    return result;
  });
}

/**
 * Title Case for a label given as a node: strings, and the strings directly inside fragments and
 * arrays, change; any other element (a tooltip, a link) is left as it is.
 */
export function titleCaseNode(node: React.ReactNode): React.ReactNode {
  if (typeof node === 'string') return toTitleCase(node);
  if (Array.isArray(node)) return node.map(child => titleCaseNode(child));
  if (React.isValidElement<{ children?: React.ReactNode }>(node) && node.type === React.Fragment) {
    const { children } = node.props;
    // Spread an array back as separate children so React does not ask for keys.
    return Array.isArray(children)
      ? React.cloneElement(node, undefined, ...children.map(child => titleCaseNode(child)))
      : React.cloneElement(node, undefined, titleCaseNode(children));
  }
  return node;
}
