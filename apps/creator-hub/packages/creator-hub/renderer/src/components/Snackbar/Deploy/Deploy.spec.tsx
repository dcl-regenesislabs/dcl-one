import { Provider } from 'react-redux';
import { act, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { actions } from '/@/modules/store/snackbar';
import { SUCCESS_DURATION_IN_MS, createCustomNotification } from '/@/modules/store/snackbar/utils';

import { createTestStore, type TestStore } from '../../../../tests/utils/testStore';
import { Snackbar } from '..';

const PATH = '/scenes/final-boss';

vi.mock('/@/modules/store/translation/utils', async importOriginal => ({
  ...((await importOriginal()) as object),
  t: (id: string) => id,
}));
vi.mock('/@/hooks/useDeploy', () => ({
  useDeploy: () => ({
    getDeployment: () => ({ status: 'complete', info: { title: 'Final Boss' } }),
  }),
}));
vi.mock('/@/hooks/useWorkspace', () => ({
  useWorkspace: () => ({ projects: [{ path: '/scenes/final-boss' }] }),
}));
vi.mock('/@/hooks/useEditor', () => ({ useEditor: () => ({ isInstallingProject: false }) }));
vi.mock('/@/hooks/useExternalAgentAccess', () => ({ useExternalAgentAccess: vi.fn() }));
// The dialog reads store slices and breakpoints this environment does not fill; only whether it is open matters here.
vi.mock('/@/components/Modals/PublishProject', () => ({
  PublishProject: ({ open }: { open: boolean }) => (open ? <div role="dialog">Deploy</div> : null),
}));

const wait = (ms: number) =>
  act(() => {
    vi.advanceTimersByTime(ms);
  });

const deployNotices = (store: TestStore) =>
  store.getState().snackbar.notifications.filter($ => $.type === 'deploy');

describe('when a deploy succeeded', () => {
  let store: TestStore;

  beforeEach(() => {
    vi.useFakeTimers();
    store = createTestStore();
    store.dispatch(
      actions.pushSnackbar(
        createCustomNotification(
          { type: 'deploy', path: PATH },
          { duration: SUCCESS_DURATION_IN_MS, requestId: PATH },
        ),
      ),
    );
    render(
      <Provider store={store}>
        <Snackbar />
      </Provider>,
    );
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it('should close its notice after the success duration', () => {
    wait(SUCCESS_DURATION_IN_MS + 100);

    expect(deployNotices(store)).toHaveLength(0);
  });

  describe('and View is clicked', () => {
    beforeEach(() => {
      fireEvent.click(screen.getByRole('button', { name: 'snackbar.deploy.success.actions.view' }));
      wait(SUCCESS_DURATION_IN_MS * 4);
    });

    it('should keep the notice open past its duration', () => {
      expect(deployNotices(store)).toEqual([expect.objectContaining({ id: PATH, duration: 0 })]);
    });

    it('should keep its dialog open', () => {
      expect(screen.getByRole('dialog').textContent).toBe('Deploy');
    });
  });
});
