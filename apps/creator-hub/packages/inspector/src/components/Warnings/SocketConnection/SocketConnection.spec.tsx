import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act, cleanup, render, screen } from '@testing-library/react';
import { configureStore } from '@reduxjs/toolkit';
import { Provider } from 'react-redux';

import dataLayerReducer, {
  ErrorType,
  clearError,
  connected,
  error,
  reconnect,
} from '../../../redux/data-layer';
import SocketConnection, { OPERATION_ERROR_VISIBLE_MS } from './SocketConnection';

const createStore = () => configureStore({ reducer: { dataLayer: dataLayerReducer } });
let store: ReturnType<typeof createStore>;

const renderWarning = () =>
  render(
    <Provider store={store}>
      <SocketConnection />
    </Provider>,
  );

describe('when the data layer reports errors', () => {
  beforeEach(() => {
    store = createStore();
  });

  describe('and an operation fails while the connection is down', () => {
    it('should keep the connection error', () => {
      store.dispatch(reconnect());
      store.dispatch(error({ error: ErrorType.CreateCustomAsset }));
      expect(store.getState().dataLayer.error).toBe(ErrorType.Reconnecting);
    });
  });

  describe('and the connection drops while an operation error shows', () => {
    it('should replace the operation error with the connection error', () => {
      store.dispatch(error({ error: ErrorType.CreateCustomAsset }));
      store.dispatch(error({ error: ErrorType.Disconnected }));
      expect(store.getState().dataLayer.error).toBe(ErrorType.Disconnected);
    });
  });

  describe('and an error is cleared', () => {
    it('should clear only the error it names', () => {
      store.dispatch(error({ error: ErrorType.Save }));
      store.dispatch(clearError({ error: ErrorType.CreateCustomAsset }));
      expect(store.getState().dataLayer.error).toBe(ErrorType.Save);
      store.dispatch(clearError({ error: ErrorType.Save }));
      expect(store.getState().dataLayer.error).toBeUndefined();
    });
  });
});

describe('when SocketConnection shows a data-layer error', () => {
  beforeEach(() => {
    vi.useFakeTimers();
    store = createStore();
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
  });

  describe('and the error is a failed operation', () => {
    it('should dismiss it after a while', () => {
      renderWarning();
      act(() => {
        store.dispatch(error({ error: ErrorType.CreateCustomAsset }));
      });
      expect(screen.getByText('Failed to create custom item.')).toBeTruthy();

      act(() => {
        vi.advanceTimersByTime(OPERATION_ERROR_VISIBLE_MS);
      });
      expect(screen.queryByText('Failed to create custom item.')).toBeNull();
      expect(store.getState().dataLayer.error).toBeUndefined();
    });
  });

  describe('and the same operation fails again while its error shows', () => {
    it('should show the error for its full time from the repeat', () => {
      renderWarning();
      act(() => {
        store.dispatch(error({ error: ErrorType.Save }));
      });
      act(() => {
        vi.advanceTimersByTime(OPERATION_ERROR_VISIBLE_MS - 1000);
      });
      act(() => {
        store.dispatch(error({ error: ErrorType.Save }));
      });
      act(() => {
        vi.advanceTimersByTime(OPERATION_ERROR_VISIBLE_MS - 1000);
      });
      expect(screen.getByText('Failed to save. Please try again.')).toBeTruthy();

      act(() => {
        vi.advanceTimersByTime(1000);
      });
      expect(screen.queryByText('Failed to save. Please try again.')).toBeNull();
    });
  });

  describe('and the error is a lost connection', () => {
    it('should keep it until the data layer reconnects', () => {
      renderWarning();
      act(() => {
        store.dispatch(reconnect());
        vi.advanceTimersByTime(OPERATION_ERROR_VISIBLE_MS * 5);
      });
      expect(screen.getByText('Disconnected. Trying to reconnect...')).toBeTruthy();

      act(() => {
        store.dispatch(connected({ dataLayer: undefined }));
      });
      expect(screen.queryByText('Disconnected. Trying to reconnect...')).toBeNull();
    });
  });
});
