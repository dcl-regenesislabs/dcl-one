import React, { useEffect, useCallback, useMemo, useState, useRef } from 'react';

import DclLogomark from '@atoms/DclLogomark';

import {
  getBuiltInEmote,
  getContentsUrl,
  isSmart,
  type Asset as AssetType,
} from '../../../lib/logic/catalog';
import { getConfig } from '../../../lib/logic/config';
import { InfoTooltip } from '../../ui';
import { Tooltip } from '../../ui/Tooltip';
import Asset from './Asset';

import './AssetContainer.css';

interface AuthorData {
  name: string | null;
  avatar: string | null;
  isLoading: boolean;
}

// Cache to store fetched author data
const authorDataCache = new Map<string, AuthorData>();

const DECENTRALAND_FOUNDATION_KEY = 'decentraland foundation';
const DECENTRALAND_FOUNDATION_DATA: AuthorData = {
  name: 'Decentraland Foundation',
  avatar: null,
  isLoading: false,
};

const EMPTY_AUTHOR_DATA: AuthorData = {
  name: null,
  avatar: null,
  isLoading: false,
};

const SMART_TOOLTIP_DELAY = 500;
// Room the name tooltip and its gap take above or below a tile.
const NAME_TOOLTIP_HEADROOM = 40;

type NamePosition = 'top center' | 'bottom center' | 'left center';

// A tile scrolled to the top of the list has no room above it under the catalog header: a tip
// there would cover the asset pack path. It opens below the tile, or, with no room there either,
// to its left (the smart item preview takes the right).
const getNameTooltipPosition = (tile: HTMLElement | null): NamePosition => {
  const header = tile?.closest('.assets-catalog')?.querySelector('.assets-catalog-header');
  if (!tile || !header) return 'top center';
  const box = tile.getBoundingClientRect();
  if (box.top - header.getBoundingClientRect().bottom >= NAME_TOOLTIP_HEADROOM) {
    return 'top center';
  }
  if (window.innerHeight - box.bottom >= NAME_TOOLTIP_HEADROOM) return 'bottom center';
  return 'left center';
};

const createAuthorData = (name: string | null, avatar: string | null): AuthorData => ({
  name,
  avatar,
  isLoading: false,
});

const getCachedAuthorData = (authorKey: string): AuthorData | undefined => {
  return authorDataCache.get(authorKey);
};

const setCachedAuthorData = (authorKey: string, data: AuthorData): void => {
  authorDataCache.set(authorKey, data);
};

const useAuthorData = (author: string | null): AuthorData => {
  const [state, setState] = useState<AuthorData>(() => {
    if (!author) return EMPTY_AUTHOR_DATA;

    const authorKey = author.toLowerCase();
    return getCachedAuthorData(authorKey) || EMPTY_AUTHOR_DATA;
  });

  const config = getConfig();

  useEffect(() => {
    if (!author) {
      setState(EMPTY_AUTHOR_DATA);
      return;
    }

    const authorKey = author.toLowerCase();
    const cachedData = getCachedAuthorData(authorKey);

    if (cachedData) {
      setState(cachedData);
      return;
    }

    if (authorKey === DECENTRALAND_FOUNDATION_KEY.toLowerCase()) {
      setCachedAuthorData(authorKey, DECENTRALAND_FOUNDATION_DATA);
      setState(DECENTRALAND_FOUNDATION_DATA);
      return;
    }

    setState({ ...EMPTY_AUTHOR_DATA, isLoading: true });

    const fetchAuthor = async () => {
      try {
        const req = await fetch(`${config.catalystBaseUrl}/lambdas/profiles`, {
          method: 'POST',
          body: JSON.stringify({ ids: [authorKey] }),
        });

        if (!req.ok) {
          throw new Error('Failed to fetch author data');
        }

        const data = (await req.json()) as Array<{
          avatars: Array<{
            hasClaimedName: boolean;
            name: string;
            avatar: { snapshots: { face256: string } };
          }>;
        }>;

        const profile = data[0]?.avatars[0];
        const authorData = profile
          ? createAuthorData(profile.name, profile.avatar.snapshots.face256)
          : EMPTY_AUTHOR_DATA;

        setCachedAuthorData(authorKey, authorData);
        setState(authorData);
      } catch {
        setCachedAuthorData(authorKey, EMPTY_AUTHOR_DATA);
        setState(EMPTY_AUTHOR_DATA);
      }
    };

    void fetchAuthor();
  }, [author, config.catalystBaseUrl]);

  return state;
};

const SmartItemTooltipContent: React.FC<{ asset: AssetType }> = ({ asset }) => {
  const imgSrc =
    'preview.png' in asset.contents ? getContentsUrl(asset.contents['preview.png']) : null;
  const author = useAuthorData(asset.author || null);
  const isFoundationAuthor = asset.author?.toLowerCase() === DECENTRALAND_FOUNDATION_KEY;

  const hasContent = asset.description || asset.author || imgSrc;

  if (!hasContent) {
    return null;
  }

  return (
    <div className="SmartItemTooltipContent">
      {imgSrc && (
        <img
          src={imgSrc}
          alt={asset.name}
          className="SmartItemTooltipPreviewImage"
          loading="lazy"
        />
      )}

      {(asset.description || asset.author) && (
        <div className="SmartItemTooltipText">
          {asset.description && (
            <div className="SmartItemTooltipDescription">{asset.description}</div>
          )}

          {asset.author && (
            <div className="SmartItemTooltipAuthor">
              <span>Created by</span>{' '}
              {isFoundationAuthor ? (
                <DclLogomark size={16} />
              ) : (
                author?.avatar && (
                  <img
                    src={author.avatar}
                    height={16}
                    width={16}
                    loading="lazy"
                  />
                )
              )}
              {author?.name || asset.author}
            </div>
          )}
        </div>
      )}
    </div>
  );
};

const SmartItemTooltip: React.FC<{
  asset: AssetType;
  assetRef: React.RefObject<HTMLDivElement>;
  open: boolean;
}> = ({ asset, assetRef, open }) => {
  const author = useAuthorData(asset.author || null);
  const hasTooltipContent = asset.description || asset.author || 'preview.png' in asset.contents;
  const isAuthorLoading = asset.author && author.isLoading;

  if (!hasTooltipContent || isAuthorLoading || !assetRef.current) {
    return null;
  }

  return (
    <Tooltip
      anchor={assetRef.current}
      open={open}
      side="right"
      content={<SmartItemTooltipContent asset={asset} />}
      tipClassName="SmartItemTooltip"
      keepInViewport
      bare
    />
  );
};

type AssetContainerProps = {
  value: AssetType;
  onAddToFilesystem?: (asset: AssetType) => void;
};

const AssetContainer: React.FC<AssetContainerProps> = ({ value, onAddToFilesystem }) => {
  const isSmartItem = useMemo(() => isSmart(value), [value]);
  const [isOpen, setIsOpen] = useState(false);
  const [isHovered, setIsHovered] = useState(false);
  // The name tooltip is portaled to the body, so once the grid scrolls it follows the tile out of
  // the panel and over the viewport. Hide it on any scroll until the pointer re-enters the tile.
  const [hiddenByScroll, setHiddenByScroll] = useState(false);
  const [namePosition, setNamePosition] = useState<NamePosition>('top center');
  const assetRef = useRef<HTMLDivElement>(null);
  const timeoutRef = useRef<NodeJS.Timeout>();

  const handleInfoTooltipOpen = useCallback(() => {
    setNamePosition(getNameTooltipPosition(assetRef.current));
    setIsHovered(true);
    setHiddenByScroll(false);
    if (isSmartItem) {
      timeoutRef.current = setTimeout(() => {
        setIsOpen(true);
      }, SMART_TOOLTIP_DELAY);
    }
  }, [isSmartItem]);

  const handleInfoTooltipClose = useCallback(() => {
    if (timeoutRef.current) {
      clearTimeout(timeoutRef.current);
    }
    setIsOpen(false);
    setIsHovered(false);
    setHiddenByScroll(false);
  }, []);

  useEffect(() => {
    if (!isHovered) return;
    const hide = () => {
      if (timeoutRef.current) clearTimeout(timeoutRef.current);
      setIsOpen(false);
      setHiddenByScroll(true);
    };
    window.addEventListener('scroll', hide, true);
    return () => window.removeEventListener('scroll', hide, true);
  }, [isHovered]);

  useEffect(() => {
    return () => {
      if (timeoutRef.current) {
        clearTimeout(timeoutRef.current);
      }
    };
  }, []);

  const assetElement = useMemo(
    () => (
      <Asset
        ref={assetRef}
        value={value}
        onAddToFilesystem={onAddToFilesystem}
      />
    ),
    [value, onAddToFilesystem],
  );

  return (
    <>
      <InfoTooltip
        text={
          getBuiltInEmote(value) ? (
            <>
              {value.name}
              <br />
              Built-in: available in every scene.
            </>
          ) : (
            value.name
          )
        }
        onOpen={handleInfoTooltipOpen}
        onClose={handleInfoTooltipClose}
        trigger={assetElement}
        open={isHovered && !hiddenByScroll}
        hideOnScroll={false}
        position={namePosition}
        hoverable={false}
        className="AssetNameTooltip"
        arrow
      />
      {isSmartItem && (
        <SmartItemTooltip
          asset={value}
          assetRef={assetRef}
          open={isOpen}
        />
      )}
    </>
  );
};

export default React.memo(AssetContainer);
