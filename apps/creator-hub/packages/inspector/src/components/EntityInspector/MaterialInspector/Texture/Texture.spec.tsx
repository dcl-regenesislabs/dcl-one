import React from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import type { TextureUnion } from '@dcl/ecs';

import { getValue } from '../../../../lib/logic/get-set-value';
import { TextureType } from '../types';
import TextureInspector from './Texture';
import { type Props, TEXTURE_TYPES } from './types';
import { fromTexture } from './utils';

vi.mock('../../../../hoc/withSdk', () => ({
  withSdk:
    <P,>(Component: React.FC<P & { sdk: unknown }>) =>
    (props: P) => (
      <Component
        {...props}
        sdk={{}}
      />
    ),
}));
vi.mock('../../../../hooks/sdk/useVideoPlayerOptions', () => ({
  useVideoPlayerOptions: () => [],
}));
vi.mock('../../../../hooks/useAssetOptions', () => ({ useAssetOptions: () => [] }));
vi.mock('../../../Container', () => ({
  Container: ({ children }: { children: React.ReactNode }) => <>{children}</>,
}));

// Renders the texture form over the input that the material inspector makes for `texture`.
function renderTexture(texture: TextureUnion) {
  const input = { texture: fromTexture(texture) };
  const onChange = vi.fn();
  const getInputProps = ((path: string) => ({
    value: String(getValue(input, path as never) ?? ''),
    onChange: (event: React.ChangeEvent<HTMLInputElement>) => onChange(path, event.target.value),
    onFocus: () => {},
    onBlur: () => {},
  })) as unknown as Props['getInputProps'];
  render(
    <TextureInspector
      label="Texture"
      texture={TextureType.TT_TEXTURE}
      getInputProps={getInputProps}
    />,
  );
  return { onChange };
}

const selector = (name: string) => screen.getByRole('combobox', { name, hidden: true });

// The opening keys. A disabled selector takes no pointer event in the app (style sheet).
function open(trigger: HTMLElement) {
  trigger.focus();
  fireEvent.keyDown(trigger, { key: 'Enter' });
}

afterEach(cleanup);

describe('when the texture is a uiTexture', () => {
  const uiTexture = (modes: { wrapMode?: number; filterMode?: number } = {}): TextureUnion => ({
    tex: { $case: 'uiTexture', uiTexture: { uiCanvasEntity: 513, ...modes } },
  });

  it('should show the type and the canvas entity as read-only', () => {
    renderTexture(uiTexture());

    const type = selector('Type');
    expect(type.getAttribute('aria-disabled')).toBe('true');
    expect(type.textContent).toContain('UiTexture');
    const canvas = screen.getByLabelText('UI canvas entity') as HTMLInputElement;
    expect(canvas.disabled).toBe(true);
    expect(canvas.value).toBe('513');
  });

  it('should not open the type list or change the value', () => {
    const { onChange } = renderTexture(uiTexture());

    const type = selector('Type');
    open(type);

    expect(type.getAttribute('aria-expanded')).toBe('false');
    expect(screen.queryByRole('listbox', { hidden: true })).toBeNull();
    expect(onChange).not.toHaveBeenCalled();
  });

  it('should show unset wrap and filter modes as unset and read-only', () => {
    const { onChange } = renderTexture(uiTexture());

    for (const name of ['Wrap mode', 'Filter mode']) {
      const mode = selector(name);
      expect(mode.getAttribute('aria-disabled')).toBe('true');
      expect(mode.textContent).toContain('Unset');
      open(mode);
      expect(mode.getAttribute('aria-expanded')).toBe('false');
    }
    expect(onChange).not.toHaveBeenCalled();
  });

  it('should show the modes that the value has as read-only', () => {
    renderTexture(uiTexture({ wrapMode: 0, filterMode: 2 }));

    expect(selector('Wrap mode').getAttribute('aria-disabled')).toBe('true');
    expect(selector('Wrap mode').textContent).toContain('Repeat');
    expect(selector('Filter mode').getAttribute('aria-disabled')).toBe('true');
    expect(selector('Filter mode').textContent).toContain('Trilinear');
  });
});

describe('when the texture is not a uiTexture', () => {
  it('should list the types that have an editor, without UiTexture', () => {
    renderTexture({});

    const type = selector('Type');
    expect(type.getAttribute('aria-disabled')).toBeNull();
    open(type);

    const options = within(screen.getByRole('listbox', { hidden: true })).getAllByRole('option', {
      hidden: true,
    });
    expect(options.map(option => option.textContent)).toEqual(
      TEXTURE_TYPES.map(option => option.label),
    );
    expect(options.map(option => option.textContent)).not.toContain('UiTexture');
  });

  it('should let the creator change the modes of a video texture', () => {
    const { onChange } = renderTexture({
      tex: { $case: 'videoTexture', videoTexture: { videoPlayerEntity: 512 } },
    });

    const wrap = selector('Wrap mode');
    expect(wrap.getAttribute('aria-disabled')).toBeNull();
    expect(wrap.textContent).not.toContain('Unset');
    wrap.focus();
    fireEvent.keyDown(wrap, { key: 'Enter' });
    fireEvent.keyDown(wrap, { key: 'ArrowDown' });
    fireEvent.keyDown(wrap, { key: 'Enter' });

    expect(onChange).toHaveBeenCalledTimes(1);
    expect(onChange.mock.calls[0][0]).toBe('texture.wrapMode');
  });
});
