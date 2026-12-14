import { describe, it, expect, vi } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/react';

import { ColorPicker } from '../ColorPicker';
import { ColorPanel } from './ColorPanel';

describe('ColorPanel', () => {
  it('should show the hex value', () => {
    render(
      <ColorPanel
        value="#F5C8AD"
        onChange={vi.fn()}
      />,
    );
    expect((screen.getByLabelText('Hex colour') as HTMLInputElement).value).toBe('F5C8AD');
  });

  describe('when a hex value is typed', () => {
    it('should send six digits at once, and not a part of them', () => {
      const onChange = vi.fn();
      render(
        <ColorPanel
          value="#000000"
          onChange={onChange}
        />,
      );
      const hex = screen.getByLabelText('Hex colour');
      fireEvent.change(hex, { target: { value: 'ff00' } });
      expect(onChange).not.toHaveBeenCalled();
      fireEvent.change(hex, { target: { value: 'ff0000' } });
      expect(onChange).toHaveBeenCalledWith('#FF0000');
    });

    it('should send three digits when the field is left, expanded', () => {
      const onChange = vi.fn();
      render(
        <ColorPanel
          value="#000000"
          onChange={onChange}
        />,
      );
      const hex = screen.getByLabelText('Hex colour');
      fireEvent.change(hex, { target: { value: '#abc' } });
      expect(onChange).not.toHaveBeenCalled();
      fireEvent.blur(hex);
      expect(onChange).toHaveBeenCalledWith('#AABBCC');
    });

    it('should take the colour of a pasted #RRGGBBAA', () => {
      const onChange = vi.fn();
      render(
        <ColorPanel
          value="#000000"
          onChange={onChange}
        />,
      );
      fireEvent.change(screen.getByLabelText('Hex colour'), { target: { value: '#11223380' } });
      expect(onChange).toHaveBeenCalledWith('#112233');
    });
  });
});

describe('ColorPicker', () => {
  it('should open the colour panel when the field is clicked', () => {
    const { container } = render(
      <ColorPicker
        value="#336699"
        onChange={vi.fn()}
      />,
    );
    expect(screen.queryByRole('dialog', { name: 'Colour' })).toBeNull();
    fireEvent.click(container.querySelector('.ColorPickerTextField input')!);
    expect(screen.getByRole('dialog', { name: 'Colour' })).toBeTruthy();
  });

  it('should report the picked colour as an input change', () => {
    const onChange = vi.fn();
    const { container } = render(
      <ColorPicker
        value="#336699"
        onChange={onChange}
      />,
    );
    fireEvent.click(container.querySelector('.ColorPickerTextField input')!);
    fireEvent.change(screen.getByLabelText('Hex colour'), { target: { value: '00ff00' } });
    expect(onChange.mock.calls[0][0].target.value).toBe('#00FF00');
  });

  it('should close the panel on Escape', () => {
    const { container } = render(
      <ColorPicker
        value="#336699"
        onChange={vi.fn()}
      />,
    );
    fireEvent.click(container.querySelector('.ColorPickerTextField input')!);
    fireEvent.keyDown(document, { key: 'Escape' });
    expect(screen.queryByRole('dialog', { name: 'Colour' })).toBeNull();
  });

  it('should show mixed values as they are, not as white', () => {
    const { container } = render(
      <ColorPicker
        value="--"
        onChange={vi.fn()}
      />,
    );
    const input = container.querySelector('.ColorPickerTextField input') as HTMLInputElement;
    expect(input.placeholder).toBe('--');
    expect(container.querySelector('.ColorPreview')!.hasAttribute('data-unset')).toBe(true);
  });

  it('should show the placeholder for an empty colour', () => {
    const { container } = render(
      <ColorPicker
        value=""
        onChange={vi.fn()}
      />,
    );
    const input = container.querySelector('.ColorPickerTextField input') as HTMLInputElement;
    expect(input.value).toBe('');
    expect(input.placeholder).toBe('Pick a colour');
  });

  it('should not write a colour when the panel only opens', () => {
    const onChange = vi.fn();
    const { container } = render(
      <ColorPicker
        value="--"
        onChange={onChange}
      />,
    );
    fireEvent.click(container.querySelector('.ColorPickerTextField input')!);
    expect(screen.getByRole('dialog', { name: 'Colour' })).toBeTruthy();
    expect(onChange).not.toHaveBeenCalled();
  });

  it('should not open when disabled', () => {
    const { container } = render(
      <ColorPicker
        value="#336699"
        disabled
        onChange={vi.fn()}
      />,
    );
    fireEvent.click(container.querySelector('.ColorPickerTextField input')!);
    expect(screen.queryByRole('dialog', { name: 'Colour' })).toBeNull();
  });
});
