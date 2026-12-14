import { describe, it, expect, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';

import { RgbaColorField } from './RgbaColorField';

describe('RgbaColorField', () => {
  describe('when the opacity box is emptied', () => {
    it('should not set the opacity to 0', async () => {
      const onChange = vi.fn();
      render(
        <RgbaColorField
          value={{ r: 1, g: 0, b: 0, a: 0.5 }}
          onChange={onChange}
        />,
      );
      fireEvent.change(screen.getByLabelText('Opacity percent'), { target: { value: '' } });
      // the field reports changes on the next tick
      await new Promise(resolve => setTimeout(resolve, 10));
      expect(onChange).not.toHaveBeenCalled();
    });
  });

  describe('when an opacity is typed', () => {
    it('should send it with the colour', async () => {
      const onChange = vi.fn();
      render(
        <RgbaColorField
          value={{ r: 1, g: 0, b: 0, a: 0.5 }}
          onChange={onChange}
        />,
      );
      fireEvent.change(screen.getByLabelText('Opacity percent'), { target: { value: '25' } });
      await waitFor(() => expect(onChange).toHaveBeenCalledWith({ r: 1, g: 0, b: 0, a: 0.25 }));
    });
  });
});
