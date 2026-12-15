import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';

import en from '/@/modules/store/translation/locales/en.json';
import es from '/@/modules/store/translation/locales/es.json';
import zh from '/@/modules/store/translation/locales/zh.json';
import { TestProviders } from '../../../../tests/utils/TestProviders';
import { ExternalAgentAccess } from '.';

// Read from disk: vitest stubs stylesheet imports (even `?raw`) to empty strings.
const snackbarCss = readFileSync(join(__dirname, '../Alert.module.css'), 'utf8');

function lookup(locale: object, id: string): unknown {
  return id.split('.').reduce<any>((node, key) => node?.[key], locale);
}

vi.mock('/@/modules/store/translation/utils', () => ({
  t: (id: string) => lookup(en, id) ?? id,
}));

const updateAppSettings = vi.fn();

vi.mock('/@/hooks/useSettings', () => ({
  useSettings: () => ({ settings: { exposeMcpServer: false }, updateAppSettings }),
}));

function renderNotice(onClose = vi.fn()) {
  render(
    <TestProviders>
      <div className="Snackbar">
        <ExternalAgentAccess onClose={onClose} />
      </div>
    </TestProviders>,
  );
  return onClose;
}

describe('ExternalAgentAccess', () => {
  afterEach(() => {
    cleanup();
    vi.clearAllMocks();
  });

  it.each([
    ['en', en],
    ['es', es],
    ['zh', zh],
  ])('should have a label for every answer in %s', (_name, locale) => {
    for (const key of ['title', 'actions.allow', 'actions.deny']) {
      expect(lookup(locale, `snackbar.external_agent_access.${key}`)).toEqual(expect.any(String));
    }
  });

  it('should show both answers with their labels', () => {
    renderNotice();

    expect(screen.getByRole('button', { name: 'Allow' })).toBeTruthy();
    expect(screen.getByRole('button', { name: "Don't allow" })).toBeTruthy();
  });

  // A notice's buttons are the design system's: never ruby text. Selector text, not computed style:
  // happy-dom ignores specificity.
  it('should paint no button text of a notice ruby', () => {
    const rubyText = [
      ...snackbarCss.matchAll(/(?:^|[;{\s])color:\s*var\(--dcl(?:-brand-ruby)?\)/g),
    ];

    expect(rubyText).toEqual([]);
  });

  it("should show Don't allow as the secondary answer and Allow as the primary one", () => {
    renderNotice();

    expect(screen.getByRole('button', { name: "Don't allow" }).className).toContain('btn--ghost');
    expect(screen.getByRole('button', { name: 'Allow' }).className).toContain('btn--primary');
  });

  it('should turn outside access on and close when Allow is clicked', () => {
    const onClose = renderNotice();

    fireEvent.click(screen.getByRole('button', { name: 'Allow' }));

    expect(updateAppSettings).toHaveBeenCalledWith({ exposeMcpServer: true });
    expect(onClose).toHaveBeenCalled();
  });

  it("should close without changing settings when Don't allow is clicked", () => {
    const onClose = renderNotice();

    fireEvent.click(screen.getByRole('button', { name: "Don't allow" }));

    expect(updateAppSettings).not.toHaveBeenCalled();
    expect(onClose).toHaveBeenCalled();
  });
});
