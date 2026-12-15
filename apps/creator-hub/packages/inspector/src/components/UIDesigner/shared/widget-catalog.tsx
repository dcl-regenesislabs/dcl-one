import React from 'react';

import {
  EditorNodeTypeButton,
  EditorNodeTypeContainer,
  EditorNodeTypeDropdown,
  EditorNodeTypeFullScreen,
  EditorNodeTypeImage,
  EditorNodeTypeInput,
  EditorNodeTypeLabel,
} from '@dcl/one-ui';

import type { UINodeType, WidgetKind, WidgetPreset } from './tree-model';

/** The design's editor/node-type-* glyphs, sized to the surrounding text. */
const NODE_ICON = { size: '1em', 'aria-hidden': true } as const;

export interface WidgetDef {
  id: string;
  type: UINodeType;
  label: string;
  icon: JSX.Element;
  keywords?: string[];
  preset?: WidgetPreset;
}

export interface WidgetCategory {
  category: string;
  items: WidgetDef[];
}

/** Single source of truth for the widget set (palette, tree icons, add menu). */
export const WIDGET_CATALOG: WidgetCategory[] = [
  {
    category: 'Containers',
    items: [
      {
        id: 'fullscreen',
        type: 'UiEntity',
        label: 'Full Screen',
        icon: <EditorNodeTypeFullScreen {...NODE_ICON} />,
        preset: 'fullscreen',
        keywords: ['root', 'wrapper', 'stretch', 'fill', 'screen', 'full'],
      },
      {
        id: 'UiEntity',
        type: 'UiEntity',
        label: 'Container',
        icon: <EditorNodeTypeContainer {...NODE_ICON} />,
        keywords: ['box', 'panel', 'div', 'group', 'layout', 'flex'],
      },
      {
        id: 'image',
        type: 'UiEntity',
        label: 'Image',
        icon: <EditorNodeTypeImage {...NODE_ICON} />,
        preset: 'image',
        keywords: ['picture', 'texture', 'sprite', 'photo'],
      },
    ],
  },
  {
    category: 'Text',
    items: [
      {
        id: 'Label',
        type: 'Label',
        label: 'Label',
        icon: <EditorNodeTypeLabel {...NODE_ICON} />,
        keywords: ['text', 'caption', 'title'],
      },
      {
        id: 'Button',
        type: 'Button',
        label: 'Button',
        icon: <EditorNodeTypeButton {...NODE_ICON} />,
        keywords: ['click', 'action', 'cta'],
      },
    ],
  },
  {
    category: 'Input',
    items: [
      {
        id: 'Input',
        type: 'Input',
        label: 'Input',
        icon: <EditorNodeTypeInput {...NODE_ICON} />,
        keywords: ['text field', 'form', 'entry'],
      },
      {
        id: 'Dropdown',
        type: 'Dropdown',
        label: 'Dropdown',
        icon: <EditorNodeTypeDropdown {...NODE_ICON} />,
        keywords: ['select', 'combo', 'options'],
      },
    ],
  },
];

/** Flat list of all widgets, derived from the catalog. */
export const WIDGET_LIST: WidgetDef[] = WIDGET_CATALOG.flatMap(c => c.items);

/** Widget icons keyed by label (which coincides with the WidgetKind). */
export const WIDGET_ICONS = Object.fromEntries(WIDGET_LIST.map(w => [w.label, w.icon])) as Record<
  WidgetKind,
  JSX.Element
>;
