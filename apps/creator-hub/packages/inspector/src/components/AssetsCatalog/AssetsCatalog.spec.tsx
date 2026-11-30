import { fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it, vi, beforeEach } from 'vitest';

import type { Asset, AssetPack } from '../../lib/logic/catalog';
import AssetsCatalog from './AssetsCatalog';

vi.mock('../../lib/logic/analytics', () => ({
  analytics: { track: vi.fn() },
  Event: {},
}));

vi.mock('./Header', () => ({
  Header: ({
    onSearch,
    onChangeTheme,
  }: {
    onSearch: (value: string) => void;
    onChangeTheme: (value?: AssetPack) => void;
  }) => (
    <div>
      <input
        aria-label="Search"
        onChange={event => onSearch(event.target.value)}
      />
      <button onClick={() => onChangeTheme(pack)}>Open pack</button>
    </div>
  ),
}));

vi.mock('./Assets', () => ({
  Assets: ({ assets }: { assets: Asset[] }) => (
    <ul>
      {assets.map($ => (
        <li key={$.id}>{$.name}</li>
      ))}
    </ul>
  ),
}));

const asset = (id: string, name: string, category: string) =>
  ({ id, name, category, tags: [], description: '', contents: {} }) as unknown as Asset;

const pack = {
  id: 'pack',
  name: 'Pack',
  thumbnail: '',
  assets: [asset('grass', 'Grass Tile', 'ground'), asset('chair', 'Wooden Chair', 'furniture')],
} as unknown as AssetPack;

const toggle = (category: string) =>
  fireEvent.click(screen.getByRole('button', { name: new RegExp(`^${category}`, 'i') }));
const search = (value: string) =>
  fireEvent.change(screen.getByLabelText('Search'), { target: { value } });

describe('AssetsCatalog', () => {
  beforeEach(() => {
    render(<AssetsCatalog catalog={[pack]} />);
    fireEvent.click(screen.getByText('Open pack'));
    toggle('ground');
  });

  describe('when a section closed while browsing holds search results', () => {
    beforeEach(() => {
      search('grass');
    });

    it('should show them', () => {
      expect(screen.getByText('Grass Tile')).toBeTruthy();
    });

    describe('and the search is cleared', () => {
      beforeEach(() => {
        search('');
      });

      it('should close the section again', () => {
        expect(screen.queryByText('Grass Tile')).toBeNull();
        expect(screen.getByText('Wooden Chair')).toBeTruthy();
      });
    });
  });

  describe('when a section is closed during a search', () => {
    beforeEach(() => {
      search('grass');
      toggle('ground');
    });

    it('should close it', () => {
      expect(screen.queryByText('Grass Tile')).toBeNull();
    });

    describe('and the query changes', () => {
      beforeEach(() => {
        search('gras');
      });

      it('should open it again', () => {
        expect(screen.getByText('Grass Tile')).toBeTruthy();
      });
    });
  });
});
