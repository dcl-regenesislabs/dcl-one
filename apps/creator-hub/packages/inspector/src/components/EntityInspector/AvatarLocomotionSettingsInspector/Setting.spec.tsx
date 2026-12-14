import { useState } from 'react';
import { describe, it, expect, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';

vi.mock('../../../hoc/withSdk', () => ({ withSdk: (component: unknown) => component }));

import { Setting } from './AvatarLocomotionSettingsInspector';

function Harness() {
  const [value, setValue] = useState<number | undefined>(5);
  return (
    <Setting
      label="Run"
      fallback={10}
      value={value}
      onChange={text => setValue(text.trim() ? Math.max(0, Number(text)) : undefined)}
    />
  );
}

describe('Locomotion setting', () => {
  describe('when a negative number is typed and the field is left', () => {
    it('should show the 0 that is stored', async () => {
      render(<Harness />);
      const input = screen.getByRole('spinbutton') as HTMLInputElement;
      fireEvent.focus(input);
      fireEvent.change(input, { target: { value: '-3' } });
      // the field reports changes on the next tick
      await new Promise(resolve => setTimeout(resolve, 10));
      fireEvent.blur(input);
      await waitFor(() =>
        expect((screen.getByRole('spinbutton') as HTMLInputElement).value).toBe('0'),
      );
    });
  });
});
