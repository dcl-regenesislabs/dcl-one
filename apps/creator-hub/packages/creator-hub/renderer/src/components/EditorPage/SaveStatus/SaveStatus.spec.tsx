import { render, screen } from '@testing-library/react';
import { beforeAll, describe, expect, it } from 'vitest';

import { flatten } from '/@/modules/store/translation/flatten';
import { en } from '/@/modules/store/translation/locales';
import { setCurrentLocale } from '/@/modules/store/translation/utils';

import { SaveStatus } from './component';

describe('SaveStatus', () => {
  beforeAll(() => {
    setCurrentLocale('en', flatten(en));
  });

  describe('when the scene is being saved', () => {
    it('should say it is saving', () => {
      render(<SaveStatus status="saving" />);
      expect(screen.getByRole('status').textContent).toContain('Saving...');
    });
  });

  describe('when the scene is saved', () => {
    it('should name the saved state for assistive technology', () => {
      render(<SaveStatus status="saved" />);
      expect(screen.getByLabelText('All changes saved')).toBeTruthy();
    });

    it('should show no label text', () => {
      render(<SaveStatus status="saved" />);
      expect(screen.getByRole('status').textContent).not.toContain('Saving');
    });
  });
});
