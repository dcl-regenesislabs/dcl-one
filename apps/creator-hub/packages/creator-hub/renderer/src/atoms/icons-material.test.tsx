import { readFileSync } from 'node:fs';
import { URL as FileURL } from 'node:url';
import { describe, expect, test } from 'vitest';
import { render, screen } from '@testing-library/react';

import * as icons from './icons-material';
import { CloseIcon, InfoOutlinedIcon } from './icons-material';

describe('material icons', () => {
  test('the file exports the 64 icons the Creator Hub uses', () => {
    expect(Object.keys(icons)).toHaveLength(64);
  });

  test('an icon is decorative by default', () => {
    const { container } = render(<CloseIcon />);

    const svg = container.querySelector('svg');
    expect(svg?.getAttribute('aria-hidden')).toBe('true');
    expect(svg?.getAttribute('focusable')).toBe('false');
    expect(screen.queryByRole('img')).toBeNull();
  });

  test('a title makes the icon an image with that name', () => {
    render(<InfoOutlinedIcon title="More information" />);

    expect(screen.getByRole('img', { name: 'More information' }).hasAttribute('aria-hidden')).toBe(
      false,
    );
  });

  test('size, tone and a class of the caller reach the svg', () => {
    const { container } = render(
      <CloseIcon
        fontSize="small"
        tone="secondary"
        className="mine"
        data-testid="x"
      />,
    );

    const svg = container.querySelector('svg');
    expect(svg?.getAttribute('data-size')).toBe('small');
    expect(svg?.getAttribute('data-tone')).toBe('secondary');
    expect(svg?.classList.contains('mine')).toBe(true);
    expect(svg?.getAttribute('data-testid')).toBe('x');
  });

  test('every icon draws inside the 24 unit box', () => {
    for (const Icon of Object.values(icons)) {
      const { container, unmount } = render(<Icon />);
      const svg = container.querySelector('svg');
      expect(svg?.getAttribute('viewBox')).toBe('0 0 24 24');
      expect(svg?.querySelector('path, circle')).not.toBeNull();
      unmount();
    }
  });

  test('the size and tone rules weigh one class, so a caller rule with a class and an element wins', () => {
    const stylesheet = readFileSync(
      new FileURL('./icons-material.module.css', import.meta.url),
      'utf8',
    );
    const selectors = [...stylesheet.matchAll(/^([^\s/{}][^{}]*)\{/gm)].map(match =>
      (match[1] ?? '').trim(),
    );
    const sizeAndTone = selectors.filter(selector => selector.includes('data-'));
    expect(sizeAndTone).toHaveLength(8);
    for (const selector of sizeAndTone)
      expect(selector).toMatch(/^\.root:where\(\[data-(size|tone)="[a-z]+"\]\)$/);
  });
});
