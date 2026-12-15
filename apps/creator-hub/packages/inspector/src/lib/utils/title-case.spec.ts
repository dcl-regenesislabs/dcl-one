import React from 'react';
import { describe, expect, it } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';

import { titleCaseNode, toTitleCase } from './title-case';

describe('toTitleCase', () => {
  it('capitalises every word', () => {
    expect(toTitleCase('Visible layer')).toBe('Visible Layer');
    expect(toTitleCase('corner radius')).toBe('Corner Radius');
  });

  it('keeps connecting words lowercase, except at the start', () => {
    expect(toTitleCase('Created by')).toBe('Created by');
    expect(toTitleCase('distance to the player')).toBe('Distance to the Player');
    expect(toTitleCase('on click')).toBe('On Click');
  });

  it('keeps words that are not plain lowercase as written', () => {
    expect(toTitleCase('onMouseDown handler')).toBe('onMouseDown Handler');
    expect(toTitleCase('Email (optional)')).toBe('Email (optional)');
    expect(toTitleCase('size 2x')).toBe('Size 2x');
    expect(toTitleCase('GLTF model')).toBe('GLTF Model');
  });

  it('keeps hyphenated and possessive words whole', () => {
    expect(toTitleCase("tips recipient's wallet")).toBe("Tips Recipient's Wallet");
    expect(toTitleCase('left-click action')).toBe('Left-click Action');
  });
});

describe('titleCaseNode', () => {
  it('changes the strings of a fragment and leaves other elements alone', () => {
    const node = titleCaseNode(
      React.createElement(
        React.Fragment,
        null,
        'Visible layer ',
        React.createElement('b', null, 'keep me'),
      ),
    );
    expect(renderToStaticMarkup(React.createElement('span', null, node))).toBe(
      '<span>Visible Layer <b>keep me</b></span>',
    );
  });

  it('passes numbers and empty values through', () => {
    expect(titleCaseNode(3)).toBe(3);
    expect(titleCaseNode(null)).toBe(null);
  });
});
