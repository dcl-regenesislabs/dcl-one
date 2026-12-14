import { describe, expect, it } from 'vitest';
import { supportsBevyRenderer, supportsUiDesigner } from '../flags';

describe('supportsUiDesigner', () => {
  it('accepts 7.26.0 and newer', () => {
    expect(supportsUiDesigner('7.26.0')).toBe(true);
    expect(supportsUiDesigner('7.26.4')).toBe(true);
    expect(supportsUiDesigner('7.27.0')).toBe(true);
    expect(supportsUiDesigner('8.0.0')).toBe(true);
  });

  it('rejects anything older than 7.26.0', () => {
    expect(supportsUiDesigner('7.25.0')).toBe(false);
    expect(supportsUiDesigner('7.20.4')).toBe(false);
    expect(supportsUiDesigner('6.99.99')).toBe(false);
  });

  it('rejects a missing version', () => {
    expect(supportsUiDesigner(null)).toBe(false);
    expect(supportsUiDesigner(undefined)).toBe(false);
    expect(supportsUiDesigner('')).toBe(false);
  });
});

describe('supportsBevyRenderer', () => {
  it('accepts 7.24.0 and newer, snapshot builds included', () => {
    expect(supportsBevyRenderer('7.24.0')).toBe(true);
    expect(supportsBevyRenderer('7.35.2')).toBe(true);
    expect(supportsBevyRenderer('7.34.1-45870774320.commit-456d0c1')).toBe(true);
  });

  it('rejects anything older than 7.24.0, whose sdk-commands rejects --no-client', () => {
    expect(supportsBevyRenderer('7.23.9')).toBe(false);
    expect(supportsBevyRenderer('7.20.4')).toBe(false);
    expect(supportsBevyRenderer('7.24.0-1234.commit-abc')).toBe(false);
  });

  it('rejects a missing version', () => {
    expect(supportsBevyRenderer(null)).toBe(false);
    expect(supportsBevyRenderer(undefined)).toBe(false);
  });
});
