import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render, screen } from '@testing-library/react';

import Container from './Container';

vi.mock('../../hooks/sdk/useComponentClipboard', () => ({
  useComponentClipboard: () => ({ enabled: false, canReset: false }),
}));

describe('Container', () => {
  afterEach(cleanup);

  describe('when the label is a fixed section title', () => {
    it('should show it in Title Case', () => {
      render(<Container label="visible layer" />);

      expect(screen.getByText('Visible Layer')).toBeTruthy();
    });
  });

  describe('when the label is a name the user chose', () => {
    it('should show it as written', () => {
      render(
        <Container
          label="door-controller"
          keepCase
        />,
      );

      expect(screen.getByText('door-controller')).toBeTruthy();
      expect(screen.queryByText('Door-controller')).toBeNull();
    });
  });
});
