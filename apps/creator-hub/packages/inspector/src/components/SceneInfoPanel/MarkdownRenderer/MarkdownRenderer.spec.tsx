import React from 'react';
import { cleanup, render } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { sanitizeUrl } from './elements';
import MarkdownRenderer from './MarkdownRenderer';

vi.mock('../../../hooks/useAssetUrl', () => ({
  useAssetUrl: (src: string | undefined) => src,
}));
vi.mock('../../../redux/hooks', () => ({
  useAppDispatch: () => vi.fn(),
}));
vi.mock('../../../lib/rpc/scene', () => ({
  getSceneClient: () => null,
}));

type TestWindow = {
  happyDOM: { settings: { fetch: { interceptor: unknown } } };
  Response: typeof Response;
};

function renderMarkdown(content: string) {
  return render(<MarkdownRenderer content={content} />).container;
}

describe('MarkdownRenderer', () => {
  beforeEach(() => {
    // A rendered frame must not load its page in a test.
    (window as unknown as TestWindow).happyDOM.settings.fetch.interceptor = {
      beforeAsyncRequest: async ({ window: frameWindow }: { window: TestWindow }) =>
        new frameWindow.Response('<html></html>'),
    };
  });

  afterEach(() => {
    cleanup();
    (window as unknown as TestWindow).happyDOM.settings.fetch.interceptor = null;
  });

  it('renders markdown formatting', () => {
    const container = renderMarkdown(
      [
        '# Title',
        '',
        '- one',
        '- [x] done',
        '',
        '[Docs](https://example.com/docs)',
        '',
        '| a | b |',
        '|:--|--:|',
        '| 1 | 2 |',
      ].join('\n'),
    );

    expect(container.querySelector('h1')?.textContent).toBe('Title');
    expect(container.querySelectorAll('li')).toHaveLength(2);
    const checkbox = container.querySelector('input');
    expect(checkbox?.getAttribute('type')).toBe('checkbox');
    expect(checkbox?.hasAttribute('readonly')).toBe(true);
    expect(container.querySelector('a')?.getAttribute('href')).toBe('https://example.com/docs');
    expect(container.querySelector('td')?.getAttribute('style')).toContain('text-align');
  });

  it.each([
    ['a self-closing tag', '<script src="example.js"/>'],
    ['an uppercase self-closing tag', '<SCRIPT src="example.js"/>'],
    ['a mixed-case self-closing tag', '<ScRiPt src="example.js"/>'],
    ['a block', '<script>\nconst a = 1;\n</script>'],
    ['an uppercase block', '<SCRIPT>\nconst a = 1;\n</SCRIPT>'],
  ])('does not render a script from %s', (_case, content) => {
    const container = renderMarkdown(`Text\n\n${content}\n`);
    expect(container.querySelector('script')).toBeNull();
  });

  it.each([
    '<iframe srcdoc="<b>example</b>"></iframe>',
    '<IFRAME srcDoc="<b>example</b>"/>',
    '<Iframe SRCDOC="<b>example</b>"/>',
  ])('does not render an inline frame document: %s', content => {
    const container = renderMarkdown(`Text\n\n${content}\n`);
    expect(container.querySelector('iframe')).toBeNull();
  });

  it('renders an allowed frame through the sandboxed component, in any casing', () => {
    const container = renderMarkdown(
      'Text\n\n<IFRAME SRC="https://www.youtube.com/embed/example"/>\n',
    );
    const frame = container.querySelector('iframe');
    expect(frame?.getAttribute('src')).toBe('https://www.youtube.com/embed/example');
    expect(frame?.getAttribute('sandbox')).toBe('allow-scripts allow-same-origin allow-popups');
  });

  it('does not render a frame from another origin', () => {
    const container = renderMarkdown('Text\n\n<IFRAME SRC="https://example.com/page"/>\n');
    expect(container.querySelector('iframe')).toBeNull();
  });

  it.each([
    '[link](javascript:void(0))',
    '<a href="javascript:void 0">link</a>',
    '<A HREF="javascript:void 0">link</A>',
    '<a href="data:text/plain,example">link</a>',
    '<a href="http://example.com">link</a>',
  ])('drops a non-https link target: %s', content => {
    const container = renderMarkdown(`Text ${content}\n`);
    const link = container.querySelector('a');
    expect(link?.textContent).toBe('link');
    expect(link?.hasAttribute('href')).toBe(false);
  });

  it('keeps a scene file path as a link target', () => {
    const container = renderMarkdown('Text [readme](docs/readme.md)\n');
    expect(container.querySelector('a')?.getAttribute('href')).toBe('docs/readme.md');
  });

  it('drops attributes that are not allowed', () => {
    const container = renderMarkdown(
      'Text\n\n<IMG SRC="https://example.com/a.png" ONERROR="void 0" style="color: red" title="t"/>\n',
    );
    const image = container.querySelector('img');
    expect(image?.getAttribute('src')).toBe('https://example.com/a.png');
    expect(image?.getAttribute('title')).toBe('t');
    expect(image?.getAttributeNames().map(name => name.toLowerCase())).not.toContain('onerror');
    expect(image?.hasAttribute('style')).toBe(false);
  });

  it.each([
    '<object data="example.bin"></object>',
    '<EMBED src="example.bin"/>',
    '<style>\np { color: red }\n</style>',
    '<form action="https://example.com"><button>go</button></form>',
    '<input type="text"/>',
    '<svg><circle r="1"/></svg>',
  ])('does not render a tag outside the allowed list: %s', content => {
    const container = renderMarkdown(`Text\n\n${content}\n`);
    expect(
      container.querySelector('object, embed, style, form, button, input, svg, circle'),
    ).toBeNull();
  });
});

describe('MarkdownRenderer with untrusted markup in other positions', () => {
  afterEach(cleanup);

  it('renders nothing for a disallowed tag that is the whole document', () => {
    const container = renderMarkdown('<SCRIPT src="example.js"/>');
    expect(container.querySelector('script')).toBeNull();
  });

  it('applies the rules inside footnotes', () => {
    const container = renderMarkdown(
      'Text[^1]\n\n[^1]: <IFRAME srcDoc="<b>example</b>"/> <A HREF="javascript:void(0)">note</A>\n',
    );
    expect(container.querySelector('iframe')).toBeNull();
    expect(container.querySelector('a[href^="javascript"]')).toBeNull();
  });

  it('drops a non-https target from reference links and autolinks', () => {
    const container = renderMarkdown(
      'See [ref][r] and <javascript:void(0)>.\n\n[r]: javascript:void(0)\n',
    );
    for (const link of container.querySelectorAll('a')) {
      expect(link.getAttribute('href') ?? '').not.toMatch(/^javascript/i);
    }
  });

  it('keeps only allowed attributes on media', () => {
    const container = renderMarkdown(
      'Text\n\n<VIDEO SRC="https://example.com/a.mp4" POSTER="https://example.com/p.png" SRCSET="https://example.com/b.mp4" ONPLAY="void 0"/>\n',
    );
    const video = container.querySelector('video');
    expect(video?.getAttribute('src')).toBe('https://example.com/a.mp4');
    const names = video?.getAttributeNames().map(name => name.toLowerCase()) ?? [];
    expect(names).not.toContain('poster');
    expect(names).not.toContain('srcset');
    expect(names).not.toContain('onplay');
  });

  it('drops event attributes on details', () => {
    const container = renderMarkdown(
      'Text\n\n<details open ontoggle="void 0"><summary>More</summary>Body</details>\n',
    );
    const details = container.querySelector('details');
    expect(details).not.toBeNull();
    expect(details?.getAttributeNames().map(name => name.toLowerCase())).not.toContain('ontoggle');
  });

  it('drops id and class', () => {
    const container = renderMarkdown(
      'Text\n\n<IMG SRC="https://example.com/a.png" class="Modal" id="root"/>\n',
    );
    const image = container.querySelector('img');
    expect(image?.hasAttribute('class')).toBe(false);
    expect(image?.hasAttribute('id')).toBe(false);
  });

  it('does not turn an attribute value into markup', () => {
    const container = renderMarkdown('Text\n\n<span title="<img src=x>">label</span>\n');
    expect(container.querySelector('span img')).toBeNull();
    expect(container.querySelector('img')).toBeNull();
  });
});

describe('sanitizeUrl', () => {
  it.each([
    ['https://example.com/a', 'https://example.com/a'],
    ['images/a.png', 'images/a.png'],
    ['http://example.com/a', ''],
    ['javascript:void 0', ''],
    [' javascript:void 0', ''],
    ['JAVASCRIPT:void 0', ''],
    ['data:text/plain,example', ''],
    ['//example.com/a', ''],
    ['\\\\example.com\\a', ''],
    ['/\\example.com/a', ''],
    [' //example.com/a', ''],
    ['/\t/example.com/a', ''],
    ['/images/a.png', '/images/a.png'],
    ['', ''],
    [undefined, ''],
  ])('%s -> %s', (input, expected) => {
    expect(sanitizeUrl(input)).toBe(expected);
  });
});
