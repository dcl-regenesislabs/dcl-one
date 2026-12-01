import { Provider } from 'react-redux';
import { MemoryRouter, Route, Routes } from 'react-router';
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { flatten } from '/@/modules/store/translation/flatten';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';

import { en } from '/@/modules/store/translation/locales';
import { setCurrentLocale } from '/@/modules/store/translation/utils';
import { FeatureFlag } from '/@/modules/store/featureFlags';

import * as api from '/@/lib/creatorFundApi';

import { tracked } from '../../../../tests/utils/analytics';
import { createTestStore } from '../../../../tests/utils/testStore';

import { BANNER_DISMISSED_KEY, CreatorFundBanner } from './CreatorFundBanner';

const { isEnabled, auth } = vi.hoisted(() => ({
  isEnabled: vi.fn((_flag: string) => true),
  auth: { isSignedIn: false },
}));

vi.mock('/@/hooks/useFeatureFlags', () => ({ useFeatureFlags: () => ({ isEnabled }) }));
vi.mock('/@/hooks/useAuth', () => ({ useAuth: () => auth }));
vi.mock('/@/lib/creatorFundApi', () => ({ getEnrollment: vi.fn() }));

const ENROLLMENT = {
  status: 'active' as const,
  enrolled_at: '2026-10-30T14:02:11Z',
  terms_version: 2,
  first_name: 'Jane',
  last_name: 'Doe',
  email: 'jane.doe@example.com',
  email_verified_at: null,
};

const TITLE = 'Creator Fund: Earn in Decentraland';

const renderHome = () =>
  render(
    <Provider store={createTestStore()}>
      <MemoryRouter initialEntries={['/home']}>
        <Routes>
          <Route
            path="/home"
            element={<CreatorFundBanner />}
          />
          <Route
            path="/earn"
            element={<p>Earn page</p>}
          />
        </Routes>
      </MemoryRouter>
    </Provider>,
  );

const queryBanner = () => screen.queryByRole('region', { name: TITLE });

describe('CreatorFundBanner', () => {
  beforeAll(() => {
    setCurrentLocale('en', flatten(en));
  });

  beforeEach(() => {
    localStorage.clear();
  });

  afterEach(() => {
    cleanup();
    isEnabled.mockImplementation(() => true);
    auth.isSignedIn = false;
    vi.mocked(api.getEnrollment).mockReset();
  });

  describe('when the creator is signed out', () => {
    it('should show without asking for the enrollment', () => {
      renderHome();
      expect(queryBanner()).not.toBeNull();
      expect(api.getEnrollment).not.toHaveBeenCalled();
    });
  });

  describe('when the signed-in creator has opted in', () => {
    beforeEach(() => {
      auth.isSignedIn = true;
      vi.mocked(api.getEnrollment).mockResolvedValue({ ok: true, status: 200, data: ENROLLMENT });
    });

    it('should never show', async () => {
      await act(async () => {
        renderHome();
      });
      expect(api.getEnrollment).toHaveBeenCalledTimes(1);
      expect(queryBanner()).toBeNull();
    });
  });

  describe.each([
    [
      'has not opted in',
      { ok: false, status: 404, error: 'not enrolled', body: { message: 'not enrolled' } },
    ],
    ['cannot be checked', { ok: false, status: 500, error: 'boom' }],
  ])('when the signed-in creator %s', (_, response) => {
    beforeEach(() => {
      auth.isSignedIn = true;
      vi.mocked(api.getEnrollment).mockResolvedValue(response as never);
    });

    it('should show once the enrollment is known', async () => {
      renderHome();
      expect(queryBanner()).toBeNull();
      expect(await screen.findByRole('region', { name: TITLE })).toBeDefined();
    });
  });

  describe('when the Creator Fund flag is off', () => {
    beforeEach(() => {
      isEnabled.mockImplementation(flag => flag !== FeatureFlag.CREATOR_FUND);
    });

    it('should not render', () => {
      renderHome();
      expect(queryBanner()).toBeNull();
    });
  });

  describe('when the Creator Fund flag is on', () => {
    it('should pitch the Creator Fund', () => {
      renderHome();
      expect(queryBanner()).not.toBeNull();
      expect(screen.getByRole('heading', { name: TITLE })).toBeDefined();
      expect(
        screen.getByText('Bring players in, keep them playing, get paid in USDC.'),
      ).toBeDefined();
    });

    it('should open the Earn page from Learn more', () => {
      renderHome();
      fireEvent.click(screen.getByRole('button', { name: 'Learn more' }));
      expect(screen.getByText('Earn page')).toBeDefined();
      expect(tracked('Creator Fund Banner Clicked')).toEqual([undefined]);
    });

    it('should hide the artwork from assistive technology', () => {
      renderHome();
      expect(screen.queryByRole('img')).toBeNull();
    });
  });

  describe('when the creator closes it', () => {
    it('should go away', () => {
      renderHome();
      fireEvent.click(screen.getByRole('button', { name: 'Close' }));
      expect(queryBanner()).toBeNull();
      expect(tracked('Creator Fund Banner Dismissed')).toEqual([undefined]);
    });

    it('should stay closed the next time Home opens', () => {
      renderHome();
      fireEvent.click(screen.getByRole('button', { name: 'Close' }));
      cleanup();

      renderHome();
      expect(queryBanner()).toBeNull();
      expect(localStorage.getItem(BANNER_DISMISSED_KEY)).toBe('true');
    });
  });

  describe('when storage is unavailable', () => {
    const denied = () => {
      throw new Error('denied');
    };

    afterEach(() => {
      vi.restoreAllMocks();
    });

    it('should still show, and still close', () => {
      // happy-dom 21 binds the Storage methods to each storage object, so a spy on
      // Storage.prototype does not see these calls.
      const getItem = vi.spyOn(localStorage, 'getItem').mockImplementation(denied);
      const setItem = vi.spyOn(localStorage, 'setItem').mockImplementation(denied);

      renderHome();
      expect(getItem).toHaveBeenCalledWith(BANNER_DISMISSED_KEY);
      expect(queryBanner()).not.toBeNull();

      fireEvent.click(screen.getByRole('button', { name: 'Close' }));
      expect(setItem).toHaveBeenCalledWith(BANNER_DISMISSED_KEY, 'true');
      expect(queryBanner()).toBeNull();
    });
  });
});
