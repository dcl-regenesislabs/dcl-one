import React from 'react';
import { describe, expect, it } from 'vitest';
import { render, screen } from '@testing-library/react';
import type { Entity } from '@dcl/ecs';
import { Font } from '@dcl/ecs';

import DynamicField from './DynamicField';
import { WidgetType } from './types';

function renderFontField(value: unknown) {
  render(
    <DynamicField
      entity={512 as Entity}
      widget={WidgetType.Dropdown}
      label="Font"
      dataSource={{ kind: 'fonts' }}
      inputProps={{ value: value as string, onChange: () => {} }}
    />,
  );
  return screen.getByRole('combobox', { hidden: true });
}

describe('when a fonts Dropdown is rendered', () => {
  it.each([undefined, ''])('should show Sans Serif while the value is %j', value => {
    expect(renderFontField(value).textContent).toContain('Sans Serif');
  });

  it('should show the font that is set', () => {
    expect(renderFontField(Font.F_MONOSPACE).textContent).toContain('Monospace');
  });
});
