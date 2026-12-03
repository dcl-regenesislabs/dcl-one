import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render, screen } from '@testing-library/react';

import Toolbar from './Toolbar';

const mocks = vi.hoisted(() => ({ renderer: 'babylon' }));

vi.mock('../../lib/renderer/controller', () => ({ getSelectedRenderer: () => mocks.renderer }));
vi.mock('./BabylonToolbar', () => ({ BabylonToolbar: () => <div>babylon toolbar</div> }));
vi.mock('./BevyToolbar', () => ({ BevyToolbar: () => <div>bevy toolbar</div> }));

describe('Toolbar', () => {
  afterEach(cleanup);

  describe('when the renderer is Bevy', () => {
    beforeEach(() => {
      mocks.renderer = 'bevy';
      render(<Toolbar />);
    });

    it('should show the Run preview toolbar', () => {
      expect(screen.getByText('bevy toolbar')).toBeTruthy();
    });
  });

  describe('when the renderer is Babylon', () => {
    beforeEach(() => {
      mocks.renderer = 'babylon';
      render(<Toolbar />);
    });

    it('should show the Babylon toolbar', () => {
      expect(screen.getByText('babylon toolbar')).toBeTruthy();
    });
  });
});
