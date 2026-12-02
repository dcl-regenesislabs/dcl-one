import React from 'react';
import type { MarkdownToJSX } from 'markdown-to-jsx';
import Markdown from 'markdown-to-jsx';

import { createSafeElement, sanitizeAttribute } from './elements';

import './MarkdownRenderer.css';

interface Props {
  content: string;
}

// Raw HTML keeps the casing it was written in, so tags and attributes are checked in
// createSafeElement on lowercased names rather than through overrides.
const OPTIONS: MarkdownToJSX.Options = {
  createElement: createSafeElement,
  sanitizer: sanitizeAttribute,
};

const MarkdownRenderer: React.FC<Props> = ({ content }) => {
  return (
    <div className="MarkdownRenderer">
      <Markdown options={OPTIONS}>{content}</Markdown>
    </div>
  );
};

export default React.memo(MarkdownRenderer);
