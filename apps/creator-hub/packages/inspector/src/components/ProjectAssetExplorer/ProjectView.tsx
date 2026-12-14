import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { AiOutlineSound as AudioIcon } from 'react-icons/ai';
import { IoIosImage as ImageIcon } from 'react-icons/io';
import { IoCubeOutline as ModelIcon, IoVideocamOutline as VideoIcon } from 'react-icons/io5';
import { FaFile as OtherIcon } from 'react-icons/fa';
import { MdOutlineEmojiPeople as EmoteIcon } from 'react-icons/md';
import { GiShirt as WearableIcon } from 'react-icons/gi';
import { SiTypescript as ScriptIcon } from 'react-icons/si';
import {
  MdChevronRight as ChevronIcon,
  MdUnfoldLess as CollapseAllIcon,
  MdUnfoldMore as ExpandAllIcon,
} from 'react-icons/md';
import { Item as MenuItem } from 'react-contexify';
import { cx } from '../../lib/utils/cx';
import type { Entity } from '@dcl/ecs';

import { useSdk } from '../../hooks/sdk/useSdk';
import { Tree } from '../Tree';
import type { DropType } from '../Tree/utils';
import { Modal } from '../Modal';
import { Button } from '../Button';
import FolderIcon from '../Icons/Folder';
import { BookIcon, MegaphoneIcon, PanelToggleIcon } from '../Icons/AssetsPanel';
import {
  CopyNameIcon,
  CopyPathIcon,
  IncludeIcon,
  LeaveOutIcon,
  NewFolderIcon,
} from '../Icons/ContextMenu';
import { getStorage } from '../../lib/data-layer/client/storage';
import { DIRECTORY } from '../../lib/data-layer/host/fs-utils';
import { AssetSearchField } from '../AssetSearchField';
import { removeEmptyFolders } from '../../lib/data-layer/remove-assets';
import { getSceneClient } from '../../lib/rpc/scene';
import { copyBuiltInEmoteName } from '../../lib/logic/built-in-emotes';
import { getAssetCatalog, getDataLayerInterface, removeAssets } from '../../redux/data-layer';
import {
  selectIsUnpublished,
  selectProjectFiles,
  selectThumbnailsLoaded,
  updatePublishRules,
} from '../../redux/app';
import { useAppDispatch, useAppSelector } from '../../redux/hooks';
import { getLocalAssetsView, setLocalAssetsView } from '../../redux/ui';
import { useContextMenu } from '../../hooks/sdk/useContextMenu';
import {
  ARROW_DOWN,
  ARROW_LEFT,
  ARROW_RIGHT,
  ARROW_UP,
  BACKSPACE,
  COPY,
  COPY_ALT,
  CUT,
  CUT_ALT,
  DELETE,
  DUPLICATE,
  DUPLICATE_ALT,
  ESCAPE,
  EXTEND_DOWN,
  EXTEND_UP,
  PASTE,
  PASTE_ALT,
  SELECT_ALL,
  SELECT_ALL_ALT,
  useHotkey,
} from '../../hooks/useHotkey';
import { determineAssetType, extractFileExtension } from '../ImportAsset/utils';
import { useAssetSelection } from '../AssetBrowserPreview';
import {
  findAssetThumbnails,
  getFilterFromTree,
  getFullNodePath,
  getModelThumbnailName,
  getOpenTarget,
  isBuiltInPath,
  isEmoteAsset,
  isLockedPath,
  isWearableAsset,
  isReadOnlyPath,
} from './utils';
import type { AiQuickAction } from '../../lib/rpc/scene/client';
import type { AssetNode, AssetNodeFolder, AssetNodeItem } from './types';
import { Tile } from './Tile';
import type { PublishAction } from './Tile/types';
import { createPublishRulesLookup } from './publish-rules';
import {
  countMatches,
  generateAssetTree,
  getEmptiedFolders,
  isMatch,
  getChildren as _getChildren,
  getUnpublishedNodes,
  TreeNode,
  ROOT,
  getTiles,
} from './tree';
import { Filters } from './Filters';
import { Filter } from './Filters/types';
import { ThumbnailGenerator } from './ThumbnailGenerator';
import { useAssetOperations } from './useAssetOperations';
import { useAssetExplorerActive } from './useAssetExplorerActive';
import {
  collectAssetReferences,
  createPathMapper,
  getBaseName,
  getParentPath,
  getRange,
  getUniqueCopyName,
  joinPath,
  pruneNestedPaths,
} from './file-ops';

export { TreeNode };

const MAX_QUEUED_THUMBNAILS = 60;

/** Adds the folders that only exist in the explorer (still empty) to a generated tree. */
function withVirtualFolders(tree: Map<string, TreeNode>, virtualFolders: string[]) {
  if (!virtualFolders.length) return tree;
  const next = new Map(tree);
  for (const virtualPath of virtualFolders) {
    let current = '';
    for (const part of virtualPath.split('/')) {
      const path = joinPath(current, part);
      if (!next.has(path)) {
        const parentKey = current || ROOT;
        const parent = next.get(parentKey);
        if (!parent) break;
        next.set(path, {
          type: 'folder',
          name: part,
          parent: current ? (next.get(current) as unknown as AssetNodeFolder) : null,
          children: [],
        });
        next.set(parentKey, { ...parent, children: [...(parent.children ?? []), path] });
      }
      current = path;
    }
  }
  return next;
}

const TREE_WIDTH_KEY = 'inspector:local-assets-tree-width';
const DEFAULT_TREE_WIDTH = 220;
const MIN_TREE_WIDTH = 130;
const MAX_TREE_WIDTH = 420;

function readTreeWidth(): number {
  try {
    const stored = Number(localStorage.getItem(TREE_WIDTH_KEY));
    if (stored >= MIN_TREE_WIDTH && stored <= MAX_TREE_WIDTH) return stored;
  } catch {
    // fall through to the default
  }
  return DEFAULT_TREE_WIDTH;
}

// Search and type filters look through every folder, not just the one being browsed.
function isFilteringBy(search: string, activeFilter: Filter): boolean {
  return !!search || (activeFilter !== Filter.All && activeFilter !== Filter.Recents);
}

// What the AI assistant's quick actions write. Their buttons open the file once it exists.
const DESIGN_DOCUMENT = 'design/gdd.md';
const PROMOTION_PAGE = 'promote/index.html';

/** Opens a scene file outside the editor: a page in the browser, anything else in the code editor. */
function openProjectFile(path: string) {
  void getSceneClient()?.openProjectFile(path).catch(console.error);
}

function getBreadcrumbs(path: string): { label: string; path: string }[] {
  const crumbs = [{ label: 'Scene', path: ROOT }];
  if (path === ROOT) return crumbs;
  const parts = path.split('/');
  parts.forEach((part, index) =>
    crumbs.push({ label: part, path: parts.slice(0, index + 1).join('/') }),
  );
  return crumbs;
}

type Props = {
  /** The top-level folders and files of the scene folder; paths are relative to it. */
  nodes: AssetNode[];
  thumbnails: { path: string; content: Uint8Array }[];
};

interface ModalState {
  isOpen: boolean;
  values: string[];
  entities: Entity[];
  /** Deleted folders, so the empty ones that only exist in the explorer go away on confirm. */
  folders: string[];
  /** Folders the deletion leaves empty, kept in the explorer on confirm. */
  emptied: string[];
}

export const DRAG_N_DROP_ASSET_KEY = 'local-asset';

const FilesTree = Tree<string>();

function ProjectView({ nodes, thumbnails }: Props) {
  const sdk = useSdk();
  const dispatch = useAppDispatch();
  const thumbnailsLoaded = useAppSelector(selectThumbnailsLoaded);
  const isUnpublished = useAppSelector(selectIsUnpublished);
  const projectFiles = useAppSelector(selectProjectFiles);
  const { handleAction } = useContextMenu();
  const containerRef = useRef<HTMLDivElement>(null);
  const { select: selectPreview } = useAssetSelection();
  const [showTree, setShowTree] = useState(true);
  const [treeWidth, setTreeWidth] = useState(readTreeWidth);
  // Back from another tab, the panel shows the folder it had; a project opens on `assets` (below).
  const savedView = useAppSelector(getLocalAssetsView);
  const [open, setOpen] = useState(() => new Set<string>([ROOT, ...(savedView?.open ?? [])]));
  const [modal, setModal] = useState<ModalState | undefined>(undefined);
  const [lastSelected, setLastSelected] = useState<string>(() => savedView?.folder ?? ROOT);
  const [selection, setSelection] = useState<string[]>(() =>
    savedView && savedView.folder !== ROOT ? [savedView.folder] : [],
  );
  const [focusItem, setFocusItem] = useState<string>('');
  const [anchor, setAnchor] = useState<string>('');
  const [search, setSearch] = useState<string>('');
  const [activeFilter, setActiveFilter] = useState(Filter.All);
  const [virtualFolders, setVirtualFolders] = useState<string[]>([]);
  const [processedThumbnails, setProcessedThumbnails] = useState<Set<string>>(new Set());
  const [thumbnailLookup, setThumbnailLookup] = useState<{
    key: string;
    loaded: boolean;
    map: Map<string, Uint8Array>;
  } | null>(null);
  const clipboard = useRef<{ paths: string[]; cut: boolean } | null>(null);
  const pendingDrop = useRef<{ items: string[]; target: string } | null>(null);

  // The tree is a map of the whole project: searching and filtering never remove folders from
  // it, they only decide which files the folder view lists.
  const generated = useMemo(() => generateAssetTree(nodes, new Set()), [nodes]);
  const realTree = generated.tree;
  const filters = useMemo(() => getFilterFromTree(generated.filters), [generated]);
  const fullTree = useMemo(
    () => withVirtualFolders(realTree, virtualFolders),
    [realTree, virtualFolders],
  );
  const tree = fullTree;

  const isFiltering = isFilteringBy(search, activeFilter);
  const matchCounts = useMemo(
    () => (isFiltering ? countMatches(tree, search, activeFilter) : new Map<string, number>()),
    [tree, search, activeFilter, isFiltering],
  );

  // Folders the user had open before a search or filter started opening them.
  const openBeforeFiltering = useRef<Set<string>>();

  // While filtering, open the folders that hold results so they are easy to find; the user's own
  // open folders come back once the filter is cleared. A search or type filter starts out covering
  // the whole project (picking a folder in the tree narrows it afterwards).
  useEffect(() => {
    if (isFiltering) {
      if (!openBeforeFiltering.current) {
        openBeforeFiltering.current = new Set(open);
        setLastSelected(ROOT);
      }
      setOpen(new Set([ROOT, ...matchCounts.keys()]));
    } else if (openBeforeFiltering.current) {
      setOpen(openBeforeFiltering.current);
      openBeforeFiltering.current = undefined;
    }
  }, [matchCounts, isFiltering]);
  const operations = useAssetOperations({ tree: fullTree, thumbnails, virtualFolders });
  const isVirtualFolder = useCallback(
    (path: string) => virtualFolders.includes(path) && !realTree.has(path),
    [virtualFolders, realTree],
  );

  useEffect(() => {
    setVirtualFolders(current => {
      const stillEmpty = current.filter(path => !realTree.has(path));
      return stillEmpty.length === current.length ? current : stillEmpty;
    });
  }, [realTree]);

  const selectionSet = useMemo(() => new Set(selection), [selection]);
  /** What an action on `path` applies to: the whole selection when `path` is part of it. */
  const getTargets = useCallback(
    (path: string) => (selectionSet.has(path) && selection.length > 1 ? selection : [path]),
    [selection, selectionSet],
  );

  /**
   * Selection
   */

  const selectOnly = useCallback((path: string) => {
    setSelection(path ? [path] : []);
    setFocusItem(path);
    setAnchor(path);
  }, []);

  const toggleSelected = useCallback((path: string) => {
    setSelection(current =>
      current.includes(path) ? current.filter($ => $ !== path) : [...current, path],
    );
    setFocusItem(path);
    setAnchor(path);
  }, []);

  const selectRange = useCallback(
    (path: string, ordered: string[]) => {
      setSelection(getRange(ordered, anchor || path, path));
      setFocusItem(path);
    },
    [anchor],
  );

  const clearSelection = useCallback(() => selectOnly(''), [selectOnly]);

  // The panel opens on the assets folder, where creators keep what goes into the scene, unless
  // they picked something before the project was listed.
  const openedOnAssets = useRef(!!savedView);
  useEffect(() => {
    if (openedOnAssets.current || !realTree.has(DIRECTORY.ASSETS)) return;
    openedOnAssets.current = true;
    if (lastSelected !== ROOT || selection.length) return;
    setOpen(current => new Set([...current, DIRECTORY.ASSETS]));
    setLastSelected(DIRECTORY.ASSETS);
    selectOnly(DIRECTORY.ASSETS);
  }, [realTree, lastSelected, selection, selectOnly]);

  // Kept for when the panel comes back from another tab; folders a search opened don't count.
  useEffect(() => {
    const folders = openBeforeFiltering.current ?? open;
    dispatch(
      setLocalAssetsView({
        folder: lastSelected,
        open: [...folders].filter(folder => folder !== ROOT),
      }),
    );
  }, [lastSelected, open, dispatch]);

  // The preview pane follows the focused item: a file previews, a folder (or nothing) clears it.
  // Code and pages have nothing to preview, so they hide the pane.
  useEffect(() => {
    const node = tree.get(focusItem);
    if (node?.type === 'asset') {
      selectPreview({
        source: 'local',
        id: focusItem,
        name: node.name,
        path: focusItem,
        builtInEmote: (node as AssetNodeItem).asset.builtInEmote,
        previewless: !!getOpenTarget(focusItem),
      });
    } else {
      selectPreview(undefined);
    }
  }, [focusItem, tree, selectPreview]);

  /**
   * Callbacks
   */

  const onSetOpen = useCallback(
    (value: string, isOpen: boolean) => {
      if (isOpen) {
        open.add(value);
      } else {
        open.delete(value);
      }
      setOpen(new Set(open));
    },
    [open, setOpen],
  );

  const getEntitiesWithAsset = useCallback(
    (assetPath: string): Entity[] => {
      if (!sdk || modal?.isOpen) return [];
      const entitiesWithAsset = new Set<Entity>();
      const { components } = sdk;
      const referencing = [
        components.GltfContainer,
        components.Script,
        components.AudioSource,
        components.VideoPlayer,
        components.Material,
        components.Actions,
        components.AvatarShape,
      ];
      for (const component of referencing) {
        for (const [entity, value] of sdk.engine.getEntitiesWith(component)) {
          const references = collectAssetReferences(value).map(path => path.toLowerCase());
          if (references.includes(assetPath.toLowerCase())) entitiesWithAsset.add(entity);
        }
      }

      return Array.from(entitiesWithAsset);
    },
    [sdk, modal],
  );

  /** Every file on disk at or below `path`, including the ones the explorer does not list. */
  const listFilesOnDisk = useCallback(
    async (path: string): Promise<string[]> => {
      const node = fullTree.get(path);
      if (!node) return [];
      if (node.type === 'asset') return [path];
      const dataLayer = getDataLayerInterface();
      if (!realTree.has(path) || !dataLayer) return [];
      const { files } = await dataLayer.getFilesSizes({ path, ignore: [] });
      if (!files.length) throw new Error(`Could not list the files of ${path}`);
      return files.map(file => file.path);
    },
    [fullTree, realTree],
  );

  const removeVirtualFolders = useCallback((folders: string[]) => {
    if (!folders.length) return;
    const isRemoved = (path: string) =>
      folders.some(folder => path === folder || path.startsWith(folder + '/'));
    setVirtualFolders(current => current.filter(path => !isRemoved(path)));
  }, []);

  /** Drops the empty folder an explorer-only rename or move left on disk, if there is one. */
  const removeFromDisk = useCallback((folder: string) => {
    const storage = getStorage();
    if (storage) void removeEmptyFolders(storage, [folder]);
  }, []);

  const keepFolders = useCallback((folders: string[]) => {
    if (!folders.length) return;
    setVirtualFolders(current => Array.from(new Set([...current, ...folders])));
  }, []);

  /** Deletes `values` with every file on disk inside them, confirming first when the scene uses one. */
  const handleRemoveMany = useCallback(
    async (values: string[]) => {
      const candidates = values.filter(value => value !== ROOT);
      const targets = pruneNestedPaths(candidates.filter(value => !isLockedPath(value)));
      if (!targets.length) {
        if (candidates.length) {
          operations.notifyError(
            "The scene data, the files the build reads by name and the built-in animations can't be deleted",
          );
        }
        return;
      }
      const folders = targets.filter(value => fullTree.get(value)?.type === 'folder');
      const emptied = getEmptiedFolders(fullTree, targets);
      let paths: string[];
      try {
        paths = (await Promise.all(targets.map(listFilesOnDisk))).flat();
      } catch (error) {
        operations.notifyError('Failed to read the files to delete', error);
        return;
      }
      const entities = paths.flatMap(path => getEntitiesWithAsset(path));
      if (entities.length) {
        setModal({ isOpen: true, values: paths, entities, folders, emptied });
        return;
      }
      removeVirtualFolders(folders);
      keepFolders(emptied);
      if (paths.length || folders.length) {
        dispatch(removeAssets({ paths, folders }));
      }
      clearSelection();
    },
    [
      fullTree,
      operations,
      listFilesOnDisk,
      getEntitiesWithAsset,
      removeVirtualFolders,
      keepFolders,
      clearSelection,
    ],
  );

  const handleRemove = useCallback(
    (value: string) => void handleRemoveMany(getTargets(value)),
    [handleRemoveMany, getTargets],
  );

  const handleConfirm = useCallback(async () => {
    if (!modal) return;
    removeVirtualFolders(modal.folders);
    keepFolders(modal.emptied);
    dispatch(
      removeAssets({
        paths: modal.values,
        folders: modal.folders,
      }),
    );
    setModal(undefined);
    clearSelection();
  }, [modal, setModal, removeVirtualFolders, keepFolders, clearSelection]);

  const handleModalClose = useCallback(() => setModal(undefined), []);

  const mentionAsset = useCallback((node: TreeNode, path: string) => {
    const builtInEmote = (node as AssetNodeItem).asset.builtInEmote;
    void getSceneClient()
      ?.mentionAsset(builtInEmote ? { builtInEmote: builtInEmote.name } : { path })
      .catch(console.error);
  }, []);

  const handleDoubleSelect = useCallback(
    (value: string) => {
      const node = tree.get(value);
      if (node?.type === 'asset') mentionAsset(node, value);
    },
    [tree, mentionAsset],
  );

  /** Double click on a card: opens a folder, mentions a file in the AI assistant. */
  const handleOpenFolder = useCallback(
    (node: TreeNode) => () => {
      const path = getFullNodePath(node).slice(1);
      if (node.type === 'asset') return mentionAsset(node, path);
      setOpen(current => new Set(current).add(path));
      setLastSelected(path);
      selectOnly(path);
    },
    [selectOnly, mentionAsset],
  );
  const handleDragContext = useCallback(() => ({ tree }), [tree]);
  // Drop targets (renderer, video inputs) read a `value` like the Tile emits; the
  // tree's default `{ items }` payload was silently ignored, so dragging from the
  // list did nothing (#1062). `items` stays so the tree's own hover hints keep working.
  const handleDragItem = useCallback(
    (items: string[], context: unknown) => ({ items, value: items[0], context }),
    [],
  );
  const getDragItems = useCallback((path: string) => getTargets(path), [getTargets]);
  const getSelectedItems = useCallback(() => selection, [selection]);
  const isOpen = useCallback((val: string) => open.has(val), [open]);

  const getChildren = useCallback((val: string) => _getChildren(val, tree), [tree]);

  const getVisibleNodes = useCallback(() => {
    const nodes: string[] = [];
    const walk = (id: string) => {
      for (const child of getChildren(id)) {
        nodes.push(child);
        if (open.has(child)) walk(child);
      }
    };
    walk(ROOT);
    return nodes;
  }, [getChildren, open]);

  const onSelect = useCallback(
    (value: string, clickType: 'single' | 'ctrl' | 'shift' = 'single') => {
      if (clickType === 'ctrl') return toggleSelected(value);
      if (clickType === 'shift') return selectRange(value, getVisibleNodes());
      if (tree.get(value)?.type === 'asset' && getOpenTarget(value)) openProjectFile(value);
      open.add(value);
      // keep the folder's cards on screen when a file is picked, so its neighbours stay visible
      setLastSelected(tree.get(value)?.type === 'asset' ? getParentPath(value) || ROOT : value);
      selectOnly(value);
    },
    [toggleSelected, selectRange, selectOnly, getVisibleNodes, open, tree],
  );

  const getAnimatedThumbnail = useCallback(
    async (value: AssetNodeItem) => {
      const name = await getModelThumbnailName(value.asset.src, 'webp');
      return thumbnails.find($ => $.path.endsWith(name))?.content;
    },
    [thumbnails],
  );

  const handleFilterClick = useCallback((type: Filter) => {
    setActiveFilter(type);
  }, []);

  /**
   * File operations (rename, duplicate, move, copy, new folder)
   */

  /** Keeps the selection, the open folders and the empty folders pointing at a renamed path. */
  const followRename = useCallback(
    (oldPath: string, newPath: string) => {
      const map = createPathMapper(oldPath, newPath);
      setSelection(current => current.map(item => map(item) ?? item));
      setFocusItem(current => map(current) ?? current);
      setAnchor(current => map(current) ?? current);
      setLastSelected(current => map(current) ?? current);
      setVirtualFolders(current => current.map(folder => map(folder) ?? folder));
      const next = new Set<string>();
      open.forEach(item => next.add(map(item) ?? item));
      setOpen(next);
    },
    [open],
  );

  const handleRename = useCallback(
    async (path: string, newName: string) => {
      if (isVirtualFolder(path)) {
        const newPath = operations.getNewFolderPath(
          getParentPath(path),
          newName,
          getBaseName(path),
        );
        if (newPath && newPath !== path) {
          followRename(path, newPath);
          removeFromDisk(path);
        }
        return;
      }
      const newPath = await operations.rename(path, newName);
      if (newPath) followRename(path, newPath);
    },
    [operations, followRename, isVirtualFolder, removeFromDisk],
  );

  /** Copies or moves `paths`; empty folders only exist in the explorer, so they move here. */
  const transfer = useCallback(
    async (paths: string[], options: { targetFolder?: string; move?: boolean }) => {
      if (options.move) keepFolders(getEmptiedFolders(fullTree, paths));
      const created: string[] = [];
      for (const path of paths.filter(isVirtualFolder)) {
        const destination = options.targetFolder ?? getParentPath(path);
        if (destination === path || destination.startsWith(path + '/')) continue;
        const name = getUniqueCopyName(
          getBaseName(path),
          operations.getSiblingNames(destination),
          true,
        );
        const newPath = joinPath(destination, options.move ? getBaseName(path) : name);
        if (options.move) {
          if (operations.getSiblingNames(destination).includes(getBaseName(path))) continue;
          followRename(path, newPath);
          removeFromDisk(path);
        } else {
          setVirtualFolders(current => [...current, newPath]);
        }
        created.push(newPath);
      }
      const real = paths.filter(path => !isVirtualFolder(path));
      created.push(...(await operations.transferMany(real, options)));
      if (created.length) {
        setSelection(created);
        setFocusItem(created[created.length - 1]);
        setAnchor(created[0]);
      }
      return created;
    },
    [operations, isVirtualFolder, followRename, removeFromDisk, keepFolders, fullTree],
  );

  const handleDuplicate = useCallback(
    (path: string) => void transfer(getTargets(path), {}),
    [transfer, getTargets],
  );

  const handleMove = useCallback(
    async (items: string[], targetFolder: string) => {
      if (!items.length) return;
      await transfer(items, { targetFolder, move: true });
      open.add(targetFolder);
      setOpen(new Set(open));
      setLastSelected(targetFolder);
    },
    [transfer, open],
  );

  const handleTreeDrop = useCallback(
    (source: string, target: string, dropType: DropType) => {
      const node = tree.get(target);
      if (!node) return;
      const folder =
        node.type === 'folder' && dropType === 'inside' ? target : getParentPath(target);
      if (!folder) {
        operations.notifyError('Drop the items on a folder to move them');
        return;
      }
      if (isReadOnlyPath(folder)) {
        operations.notifyError(`Nothing can be moved into "${getBaseName(folder)}"`);
        return;
      }
      if (!pendingDrop.current) {
        pendingDrop.current = { items: [], target: folder };
        setTimeout(() => {
          const drop = pendingDrop.current;
          pendingDrop.current = null;
          if (drop) void handleMove(drop.items, drop.target);
        }, 0);
      }
      pendingDrop.current.items.push(source);
    },
    [tree, operations, handleMove],
  );

  const handleAddChild = useCallback(
    (parentPath: string, name: string) => {
      const newPath = operations.getNewFolderPath(parentPath, name);
      if (!newPath) return;
      setVirtualFolders(current => [...current, newPath]);
      open.add(parentPath);
      open.add(newPath);
      setOpen(new Set(open));
      setLastSelected(newPath);
      selectOnly(newPath);
    },
    [operations, open, selectOnly],
  );

  const getPasteTarget = useCallback(() => {
    const reference = focusItem || lastSelected;
    const node = tree.get(reference);
    if (!node || reference === ROOT) return undefined;
    return node.type === 'folder' ? reference : getParentPath(reference) || undefined;
  }, [focusItem, lastSelected, tree]);

  const handlePaste = useCallback(async () => {
    const copied = clipboard.current;
    if (!copied) return;
    const paths = copied.paths.filter(path => fullTree.has(path));
    if (!paths.length) {
      operations.notifyError('The copied items no longer exist');
      clipboard.current = null;
      return;
    }
    const target = getPasteTarget();
    if (!target) {
      operations.notifyError('Select a folder to paste into');
      return;
    }
    if (copied.cut) {
      clipboard.current = null;
      await handleMove(paths, target);
      return;
    }
    const created = await transfer(paths, { targetFolder: target });
    if (created.length) {
      open.add(target);
      setOpen(new Set(open));
      setLastSelected(target);
    }
  }, [operations, fullTree, getPasteTarget, handleMove, transfer, open]);

  const copyRelativePaths = useCallback(
    (path: string) => operations.copyRelativePath(getTargets(path)),
    [operations, getTargets],
  );
  const copyFileNames = useCallback(
    (path: string) => operations.copyFileName(getTargets(path)),
    [operations, getTargets],
  );

  /**
   * The `.dclignore` that the menu's publish action saves for a row. Worked out once per
   * selection, `.dclignore` and tree, not on each render of every row and tile. Undefined with no
   * host to save the file.
   */
  const getPublishRules = useMemo(() => {
    const dclIgnore = projectFiles?.dclIgnore;
    if (dclIgnore === undefined) return undefined;
    return createPublishRulesLookup({
      dclIgnore,
      selection,
      isUnpublished,
      toRule: path => {
        const node = tree.get(path);
        if (!node || isBuiltInPath(path)) return undefined;
        return node.type === 'folder' ? `${path}/` : path;
      },
    });
  }, [projectFiles, selection, isUnpublished, tree]);

  /**
   * The menu action that leaves `val` (and the rest of the selection in the same state) out of the
   * published scene, or brings it back, by editing `.dclignore`. Undefined when no edit can do it
   * (files a publish always leaves out, files inside a folder that is left out) or with no host to
   * save the file.
   */
  const getPublishAction = useCallback(
    (val: string): PublishAction | undefined => {
      if (!getSceneClient()) return undefined;
      const found = getPublishRules?.(val);
      if (!found) return undefined;
      const { published, rules } = found;
      return {
        published,
        label: published ? 'Include when publishing' : 'Leave out when publishing',
        run: async () => {
          try {
            const client = getSceneClient();
            if (!client) return;
            await client.savePublishRules(rules);
            dispatch(updatePublishRules(rules));
            dispatch(getAssetCatalog());
          } catch (error) {
            operations.notifyError(
              `Could not ${published ? 'include' : 'leave out'} it: ${(error as Error).message}`,
            );
          }
        },
      };
    },
    [getPublishRules, dispatch, operations],
  );

  const getExtraContextMenu = useCallback(
    (val: string) => {
      if (isBuiltInPath(val)) {
        const emote = (tree.get(val) as AssetNodeItem | undefined)?.asset?.builtInEmote;
        if (!emote) return null;
        return (
          <MenuItem
            id="copy-name"
            onClick={handleAction(() => copyBuiltInEmoteName(emote.name))}
          >
            <CopyNameIcon />
            Copy name
          </MenuItem>
        );
      }
      const isMultiple = getTargets(val).length > 1;
      const publishAction = getPublishAction(val);
      return (
        <>
          {publishAction && (
            <MenuItem
              id="publish-toggle"
              onClick={handleAction(() => void publishAction.run())}
            >
              {publishAction.published ? <IncludeIcon /> : <LeaveOutIcon />}
              {publishAction.label}
            </MenuItem>
          )}
          <MenuItem
            id="copy-relative-path"
            onClick={handleAction(() => copyRelativePaths(val))}
          >
            <CopyPathIcon />
            {isMultiple ? 'Copy Paths' : 'Copy Path'}
          </MenuItem>
          <MenuItem
            id="copy-file-name"
            onClick={handleAction(() => copyFileNames(val))}
          >
            <CopyNameIcon />
            {isMultiple ? 'Copy file names' : 'Copy file name'}
          </MenuItem>
        </>
      );
    },
    [tree, getTargets, copyRelativePaths, copyFileNames, handleAction, getPublishAction],
  );

  const isEditableNode = useCallback(
    (val: string) => val !== ROOT && !isLockedPath(val) && tree.has(val),
    [tree],
  );
  const canRenameNode = useCallback(
    (val: string) => isEditableNode(val) && getTargets(val).length === 1,
    [isEditableNode, getTargets],
  );
  const canDuplicateNode = isEditableNode;
  const canDragNode = isEditableNode;
  const canRemoveNode = useCallback(
    (val: string) => getTargets(val).some(isEditableNode),
    [isEditableNode, getTargets],
  );
  // A fixed folder (`assets`, `src`) keeps its name and place but takes new folders.
  const canAddChild = useCallback(
    (val: string) => val !== ROOT && !isReadOnlyPath(val) && tree.get(val)?.type === 'folder',
    [tree],
  );

  const unpublishedNodes = useMemo(
    () => getUnpublishedNodes(tree, isUnpublished),
    [tree, isUnpublished],
  );
  const isNodeUnpublished = useCallback(
    (val: string) => unpublishedNodes.has(val),
    [unpublishedNodes],
  );

  const moveFocus = useCallback(
    (path: string, extend: boolean) => {
      const node = tree.get(path);
      setLastSelected(node?.type === 'asset' ? getParentPath(path) || ROOT : path);
      if (extend) selectRange(path, getVisibleNodes());
      else selectOnly(path);
    },
    [tree, selectRange, selectOnly, getVisibleNodes],
  );

  const tiles = useMemo(
    () => getTiles(lastSelected, tree, search, activeFilter),
    [lastSelected, tree, search, activeFilter],
  );
  const tileIds = useMemo(() => tiles.map(node => getFullNodePath(node).slice(1)), [tiles]);

  const explorerActive = useAssetExplorerActive(containerRef);
  const explorerKeys = { enabled: explorerActive };
  const selectionKeys = { enabled: explorerKeys.enabled && selection.length > 0 };

  const copySelection = (cut: boolean) => {
    const paths = selection.filter(path => fullTree.has(path) && !isReadOnlyPath(path));
    if (paths.length) clipboard.current = { paths, cut };
  };

  const selectAllTiles = () => {
    setSelection(tileIds);
    setAnchor(tileIds[0] ?? '');
    setFocusItem(tileIds[tileIds.length - 1] ?? '');
  };

  const moveVertically = (event: KeyboardEvent) => {
    const down = event.key === 'ArrowDown';
    const visible = getVisibleNodes();
    const index = visible.indexOf(focusItem);
    const next =
      index === -1 ? visible[down ? 0 : visible.length - 1] : visible[index + (down ? 1 : -1)];
    if (next) moveFocus(next, event.shiftKey);
  };

  const moveHorizontally = (event: KeyboardEvent) => {
    const node = focusItem ? tree.get(focusItem) : undefined;
    if (!node) return;
    const isOpenFolder = node.type === 'folder' && open.has(focusItem);
    if (event.key === 'ArrowRight') {
      if (node.type !== 'folder') return;
      if (!isOpenFolder) onSetOpen(focusItem, true);
      else if (node.children?.length) moveFocus(node.children[0], false);
    } else if (isOpenFolder) {
      onSetOpen(focusItem, false);
    } else if (tree.has(getParentPath(focusItem))) {
      moveFocus(getParentPath(focusItem), false);
    }
  };

  useHotkey([COPY, COPY_ALT], () => copySelection(false), document.body, selectionKeys);
  useHotkey([CUT, CUT_ALT], () => copySelection(true), document.body, selectionKeys);
  useHotkey([PASTE, PASTE_ALT], () => void handlePaste(), document.body, explorerKeys);
  useHotkey(
    [DUPLICATE, DUPLICATE_ALT],
    () => void transfer(selection, {}),
    document.body,
    explorerKeys,
  );
  useHotkey([SELECT_ALL, SELECT_ALL_ALT], selectAllTiles, document.body, explorerKeys);
  useHotkey(
    [DELETE, BACKSPACE],
    () => void handleRemoveMany(selection),
    document.body,
    explorerKeys,
  );
  useHotkey([ESCAPE], clearSelection, document.body, explorerKeys);
  useHotkey(
    [ARROW_UP, ARROW_DOWN, EXTEND_UP, EXTEND_DOWN],
    moveVertically,
    document.body,
    explorerKeys,
  );
  useHotkey([ARROW_LEFT, ARROW_RIGHT], moveHorizontally, document.body, explorerKeys);

  useEffect(() => {
    if (!focusItem) return;
    const escaped = focusItem.replace(/["\\]/g, '\\$&');
    containerRef.current
      ?.querySelector(`.Tree-View [data-test-id="${escaped}"]`)
      ?.scrollIntoView?.({ block: 'nearest' });
  }, [focusItem]);

  const handleTileClick = useCallback(
    (path: string) => (event: React.MouseEvent) => {
      if (event.metaKey || event.ctrlKey) toggleSelected(path);
      else if (event.shiftKey) selectRange(path, tileIds);
      else {
        selectOnly(path);
        if (tree.get(path)?.type === 'asset' && getOpenTarget(path)) openProjectFile(path);
      }
    },
    [toggleSelected, selectRange, selectOnly, tileIds, tree],
  );

  // The AI assistant's quick actions write these files; once one exists, its button opens it.
  const openOrWrite = useCallback(
    (path: string, action: AiQuickAction) => {
      if (realTree.has(path)) openProjectFile(path);
      else void getSceneClient()?.runAiQuickAction(action).catch(console.error);
    },
    [realTree],
  );
  const hasDesignDocument = realTree.has(DESIGN_DOCUMENT);
  const hasPromotionPage = realTree.has(PROMOTION_PAGE);
  const designDocumentLabel = hasDesignDocument
    ? `Open the game design document (${DESIGN_DOCUMENT})`
    : 'Plan your game with the AI assistant';
  const promotionPageLabel = hasPromotionPage
    ? `Open the social media posts (${PROMOTION_PAGE})`
    : 'Write social media posts with the AI assistant';

  const modelSources = useMemo(
    () =>
      tiles
        .filter(node => node.type === 'asset' && (node as AssetNodeItem).asset.type === 'gltf')
        .map(node => (node as AssetNodeItem).asset.src),
    [tiles],
  );
  const modelKey = modelSources.join('|');

  useEffect(() => {
    let cancelled = false;
    (async () => {
      const map = await findAssetThumbnails(modelSources, thumbnails);
      if (!cancelled) setThumbnailLookup({ key: modelKey, loaded: thumbnailsLoaded, map });
    })();
    return () => {
      cancelled = true;
    };
  }, [modelKey, thumbnails, thumbnailsLoaded]);

  const thumbnailMap =
    thumbnailLookup?.key === modelKey && (thumbnailLookup.loaded || !thumbnailsLoaded)
      ? thumbnailLookup.map
      : undefined;
  const thumbnailQueue = useMemo(
    () =>
      thumbnailsLoaded && thumbnailMap
        ? modelSources
            .filter(src => !thumbnailMap.has(src) && !processedThumbnails.has(src))
            .slice(0, MAX_QUEUED_THUMBNAILS)
        : [],
    [thumbnailsLoaded, thumbnailMap, modelSources, processedThumbnails],
  );
  const handleThumbnailProcessed = useCallback((path: string) => {
    setProcessedThumbnails(current => new Set(current).add(path));
  }, []);

  /**
   * Toolbar, breadcrumb and folder tree chrome
   */

  const resultCount = tiles.filter(node => node.type === 'asset').length;
  const crumbs = getBreadcrumbs(lastSelected);

  const handleClearFilters = useCallback(() => {
    setSearch('');
    setActiveFilter(Filter.All);
  }, []);

  const allFolderIds = useMemo(
    () => [...tree.entries()].filter(([, node]) => node.type === 'folder').map(([id]) => id),
    [tree],
  );
  const allExpanded = allFolderIds.every(id => open.has(id));

  const handleToggleAll = useCallback(
    () => setOpen(new Set(allExpanded ? [ROOT] : allFolderIds)),
    [allExpanded, allFolderIds],
  );

  const handleResizeStart = useCallback(
    (event: React.PointerEvent<HTMLDivElement>) => {
      event.preventDefault();
      const startX = event.clientX;
      const startWidth = treeWidth;
      let latest = startWidth;
      const onMove = (move: PointerEvent) => {
        latest = Math.min(
          MAX_TREE_WIDTH,
          Math.max(MIN_TREE_WIDTH, startWidth + move.clientX - startX),
        );
        setTreeWidth(latest);
      };
      const onUp = () => {
        window.removeEventListener('pointermove', onMove);
        window.removeEventListener('pointerup', onUp);
        try {
          localStorage.setItem(TREE_WIDTH_KEY, String(latest));
        } catch {
          // the width just won't be remembered
        }
      };
      window.addEventListener('pointermove', onMove);
      window.addEventListener('pointerup', onUp);
    },
    [treeWidth],
  );

  const handleResizeKey = useCallback((event: React.KeyboardEvent<HTMLDivElement>) => {
    const step = event.key === 'ArrowLeft' ? -16 : event.key === 'ArrowRight' ? 16 : 0;
    if (!step) return;
    event.preventDefault();
    setTreeWidth(width => {
      const next = Math.min(MAX_TREE_WIDTH, Math.max(MIN_TREE_WIDTH, width + step));
      try {
        localStorage.setItem(TREE_WIDTH_KEY, String(next));
      } catch {
        // the width just won't be remembered
      }
      return next;
    });
  }, []);

  // While filtering, folders show how many results they hold and nodes without any fade back.
  const renderTreeDecoration = (val: string) => {
    if (!isFiltering) return null;
    const node = tree.get(val);
    if (!node) return null;
    const count = matchCounts.get(val);
    const dim = node.type === 'folder' ? !count : !isMatch(node, search, activeFilter);
    return (
      <span className={cx('Tree-decoration', { 'is-dim': dim })}>
        {node.type === 'folder' && !!count && <em className="Tree-count">{count}</em>}
      </span>
    );
  };

  return (
    <>
      <Modal
        isOpen={!!modal?.isOpen}
        onRequestClose={handleModalClose}
        className="RemoveAsset"
      >
        <h2>
          ⚠️ Removing {modal && modal.values.length > 1 ? 'these assets' : 'this asset'} will break
          some components
        </h2>
        <div>
          <Button
            variant="primary"
            size="lg"
            onClick={handleConfirm}
          >
            Delete anyway
          </Button>
          <Button
            variant="secondary"
            size="lg"
            onClick={handleModalClose}
          >
            Cancel
          </Button>
        </div>
      </Modal>
      <div
        className="ProjectView"
        ref={containerRef}
      >
        <div
          className={cx('Tree-View', { collapsed: !showTree })}
          style={{ width: treeWidth }}
        >
          <div className="Tree-View-header">
            <button
              className="Assets-iconButton small"
              onClick={handleToggleAll}
              title={allExpanded ? 'Collapse all folders' : 'Expand all folders'}
              aria-label={allExpanded ? 'Collapse all folders' : 'Expand all folders'}
            >
              {allExpanded ? <CollapseAllIcon /> : <ExpandAllIcon />}
            </button>
            <span>Folders</span>
            <button
              className="Assets-iconButton small"
              onClick={() => openOrWrite(DESIGN_DOCUMENT, 'plan_game')}
              title={designDocumentLabel}
              aria-label={designDocumentLabel}
            >
              <BookIcon />
            </button>
            <button
              className="Assets-iconButton small"
              onClick={() => openOrWrite(PROMOTION_PAGE, 'social_posts')}
              title={promotionPageLabel}
              aria-label={promotionPageLabel}
            >
              <MegaphoneIcon />
            </button>
          </div>
          <FilesTree
            className="editor-assets-tree"
            value={ROOT}
            onAddChild={handleAddChild}
            onDrop={handleTreeDrop}
            onRemove={handleRemove}
            onRename={handleRename}
            onSelect={onSelect}
            onDoubleSelect={handleDoubleSelect}
            onSetOpen={onSetOpen}
            onDuplicate={handleDuplicate}
            getId={(value: string) => value.toString()}
            getChildren={getChildren}
            getLabel={(val: string) => tree.get(val)?.name ?? val}
            renderActionArea={renderTreeDecoration}
            getSelectedItems={getSelectedItems}
            isOpen={isOpen}
            isSelected={(val: string) => selectionSet.has(val)}
            isHidden={(val: string) => val === ROOT}
            isDimmed={isNodeUnpublished}
            showGuides
            canRename={canRenameNode}
            canRemove={canRemoveNode}
            canDrag={canDragNode}
            canDuplicate={canDuplicateNode}
            canAddChild={canAddChild}
            addChildLabel="New folder"
            addChildIcon={<NewFolderIcon />}
            getExtraContextMenu={getExtraContextMenu}
            getIcon={val => <NodeIcon value={tree.get(val)} />}
            getDragContext={handleDragContext}
            getDragItem={handleDragItem}
            dndType={DRAG_N_DROP_ASSET_KEY}
          />
        </div>
        {showTree && (
          <div
            className="ProjectView-resizer"
            role="separator"
            aria-orientation="vertical"
            aria-label="Resize folder tree"
            aria-valuenow={treeWidth}
            aria-valuemin={MIN_TREE_WIDTH}
            aria-valuemax={MAX_TREE_WIDTH}
            tabIndex={0}
            onKeyDown={handleResizeKey}
            onPointerDown={handleResizeStart}
            onDoubleClick={() => setTreeWidth(DEFAULT_TREE_WIDTH)}
          />
        )}
        <div className="ProjectView-main">
          <div className="Assets-toolbar">
            <button
              className={cx('Assets-toggle', { active: showTree })}
              onClick={() => setShowTree(value => !value)}
              title={showTree ? 'Hide folder tree' : 'Show folder tree'}
              aria-label={showTree ? 'Hide folder tree' : 'Show folder tree'}
              aria-pressed={showTree}
            >
              <PanelToggleIcon mirrored={showTree} />
            </button>
            <AssetSearchField
              value={search}
              placeholder="Search local assets"
              onChange={setSearch}
            />
            <Filters
              filters={filters}
              active={activeFilter}
              onClick={handleFilterClick}
            />
          </div>
          {/* The path only earns its row inside a subfolder; at the root it would be a dead pill. */}
          {(lastSelected !== ROOT || isFiltering) && (
            <nav
              className="Assets-crumbs"
              aria-label="Folder path"
            >
              {lastSelected !== ROOT &&
                crumbs.map((crumb, index) => (
                  <React.Fragment key={crumb.path}>
                    {index > 0 && <ChevronIcon />}
                    <button
                      className={cx({ current: index === crumbs.length - 1 })}
                      onClick={() => setLastSelected(crumb.path)}
                    >
                      {crumb.label}
                    </button>
                  </React.Fragment>
                ))}
              {isFiltering && (
                <span className="Assets-crumbs-results">
                  {resultCount} {resultCount === 1 ? 'Result' : 'Results'}
                  {lastSelected !== ROOT && (
                    <button onClick={() => setLastSelected(ROOT)}>Search all folders</button>
                  )}
                  <button onClick={handleClearFilters}>Clear</button>
                </span>
              )}
            </nav>
          )}
          <div className="ProjectView-scroll">
            {tiles.length === 0 && (
              <div className="ProjectView-empty">
                {isFiltering ? 'No assets match your search.' : 'This folder is empty.'}
              </div>
            )}
            <div className="FolderView">
              {tiles.map((node, index) => {
                const valueId = tileIds[index];
                const src = node.type === 'asset' ? (node as AssetNodeItem).asset.src : undefined;
                return (
                  <Tile
                    key={valueId}
                    valueId={valueId}
                    value={node}
                    getDragContext={handleDragContext}
                    getDragItems={getDragItems}
                    onDropItems={handleMove}
                    onClick={handleTileClick(valueId)}
                    onSelect={handleOpenFolder(node)}
                    onRemove={handleRemove}
                    onRename={handleRename}
                    onDuplicate={handleDuplicate}
                    onCopyRelativePath={copyRelativePaths}
                    onCopyFileName={copyFileNames}
                    selected={selectionSet.has(valueId)}
                    readOnly={isLockedPath(valueId)}
                    acceptsDrops={!isReadOnlyPath(valueId)}
                    unpublished={isNodeUnpublished(valueId)}
                    getPublishAction={getPublishAction}
                    actionCount={getTargets(valueId).length}
                    thumbnail={src ? thumbnailMap?.get(src) : undefined}
                    thumbnailPending={!!src && thumbnailQueue.includes(src)}
                    getAnimatedThumbnail={getAnimatedThumbnail}
                    dndType={DRAG_N_DROP_ASSET_KEY}
                  />
                );
              })}
            </div>
          </div>
        </div>
      </div>
      <ThumbnailGenerator
        queue={thumbnailQueue}
        onProcessed={handleThumbnailProcessed}
      />
    </>
  );
}

function NodeIcon({ value }: { value?: TreeNode }) {
  if (!value) return null;
  if (value.type === 'folder') {
    // Not a div: the tree clips every div inside a row (`overflow: hidden` for long names), and
    // on some machines the line box is shorter than the icon, which cut its bottom edge.
    return (
      <span className="ProjectView-nodeIcon">
        <FolderIcon />
      </span>
    );
  } else {
    const Icon = useMemo(() => {
      if (isEmoteAsset((value as AssetNodeItem).asset)) return EmoteIcon;
      if (isWearableAsset((value as AssetNodeItem).asset)) return WearableIcon;
      const classification = determineAssetType(extractFileExtension(value.name)[1]);
      switch (classification) {
        case 'Models':
          return ModelIcon;
        case 'Images':
          return ImageIcon;
        case 'Audio':
          return AudioIcon;
        case 'Video':
          return VideoIcon;
        case 'Scripts':
          return ScriptIcon;
        case 'Other':
          return OtherIcon;
      }
    }, []);

    return (
      <>
        <svg style={{ width: '4px', height: '4px' }} />
        <Icon style={{ marginRight: '4px' }} />
      </>
    );
  }
}

export default React.memo(ProjectView);
