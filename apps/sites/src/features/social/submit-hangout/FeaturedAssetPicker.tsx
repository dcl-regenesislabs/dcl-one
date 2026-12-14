import {
  Button,
  CloseButton,
  GeneralImage,
  InputWebCreatorTools,
  Notice,
  ResultsAssetEntry,
  ScrollThumb,
  ShopCard,
  textClasses,
  useEventsCopy,
} from "@dcl/one-ui";
import { highlightMatches } from "@shop/discovery/lib/highlight";
import { rarityLabel } from "@shop/discovery/lib/rarity";
import { shortAddress } from "@shop/model/address";
import { useEffect, useRef, useState } from "react";
import {
  searchFeaturedAssets,
  type FeaturedAsset,
} from "@/data/lib/catalyst/landings/hangout-options";
import { isRarity } from "@/data/lib/creators/rarities";

import styles from "./FeaturedAssetPicker.module.css";
import form from "./SubmitHangout.module.css";

export default function FeaturedAssetPicker({
  value,
  onChange,
}: {
  value: string;
  onChange: (urn: string) => void;
}) {
  const { text, errorText } = useEventsCopy();
  const searchField = useRef<HTMLInputElement>(null);
  // The saved URN, read by a finished search to recover its asset: a ref, so a change to it never restarts the search.
  const savedValue = useRef(value);
  useEffect(() => {
    savedValue.current = value;
  }, [value]);
  const resultsScroller = useRef<HTMLDivElement>(null);
  const [query, setQuery] = useState(value);
  const [pickedAsset, setPickedAsset] = useState<FeaturedAsset | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [read, setRead] = useState<{
    query: string;
    assets?: FeaturedAsset[];
    error?: string;
  } | null>(null);
  const search = query.trim();
  useEffect(() => {
    if (search.length < 3) return;
    const controller = new AbortController();
    const timer = setTimeout(() => {
      searchFeaturedAssets(search, controller.signal).then(
        (assets) => {
          if (controller.signal.aborted) return;
          setRead({ query: search, assets });
          const savedAsset = assets.find((asset) => asset.urn === savedValue.current);
          if (savedAsset) setPickedAsset(savedAsset);
        },
        (error: unknown) => {
          if (!controller.signal.aborted)
            setRead({
              query: search,
              error:
                error instanceof Error
                  ? error.message
                  : "Could not search the catalogue.",
            });
        },
      );
    }, 300);
    return () => {
      clearTimeout(timer);
      controller.abort();
    };
  }, [search, attempt]);
  const current = read?.query === search ? read : null;
  const results = current?.assets ?? [];
  const selected =
    pickedAsset?.urn === value
      ? pickedAsset
      : results.find((asset) => asset.urn === value);
  const selectedName = selected?.name ?? value;
  const selectedRarity = selected?.rarity;
  return (
    <fieldset className={`${styles.root} ${form.picker}`}>
      <legend>{text("Featured wearable, emote or collection")}</legend>
      {value && (
        <div className={styles.selected}>
          <div className={styles.selectionHeader}>
            <p className={textClasses.bodySm}>{text("Selected asset")}</p>
            <CloseButton
              variant="plain"
              aria-label={text("Remove featured asset")}
              title={text("Remove featured asset")}
              onClick={() => {
                onChange("");
                setQuery("");
                setPickedAsset(null);
                searchField.current?.focus();
              }}
            />
          </div>
          <ShopCard
            variant="catalogue"
            name={selectedName}
            image={selected?.thumbnail ?? undefined}
            placeholder={<GeneralImage size={48} />}
            rarity={isRarity(selectedRarity) ? selectedRarity : undefined}
            // The rarity's display name, as the Shop shows it, never the raw API value.
            rarityLabel={isRarity(selectedRarity) ? rarityLabel(selectedRarity) : undefined}
            aria-label={selectedName}
          />
        </div>
      )}
      <InputWebCreatorTools
        ref={searchField}
        label={text("Search featured items or collections")}
        value={query}
        onChange={(event) => setQuery(event.target.value)}
        placeholder={text("Search the catalogue or paste an asset URN")}
      />
      {search.length > 0 && search.length < 3 && (
        <p className="submit-hangout__hint">
          {text("Enter at least three characters.")}
        </p>
      )}
      {search.length >= 3 && !current && (
        <p role="status">{text("Searching the catalogue…")}</p>
      )}
      {current?.error && (
        <Notice tone="error">
          {errorText(current.error)}{" "}
          <Button
            variant="tertiary"
            size="md"
            onClick={() => setAttempt((previous) => previous + 1)}
          >
            {text("Retry asset search")}
          </Button>
        </Notice>
      )}
      {current?.assets?.length === 0 && (
        <p className="submit-hangout__hint">{text("No matching assets.")}</p>
      )}
      {results.length > 0 && (
        <div className={styles.resultsFrame}>
        <div
          ref={resultsScroller}
          className={styles.results}
          role="group"
          aria-label={text("Featured asset results")}
        >
          {(["item", "collection"] as const).map((kind) => {
            const assets = results.filter((asset) => asset.kind === kind);
            if (assets.length === 0) return null;
            const heading = text(kind === "item" ? "Items" : "Collections");
            return (
              <div key={kind}>
                <div
                  className={`${styles.heading} ${textClasses.labelSmCaps}`}
                  aria-hidden="true"
                >
                  {heading}
                </div>
                <ul className={styles.list} aria-label={heading}>
                  {assets.map((asset) => (
                    <li key={asset.urn}>
                      <button
                        type="button"
                        className={styles.asset}
                        onClick={() => {
                          onChange(asset.urn);
                          setPickedAsset(asset);
                          setQuery("");
                        }}
                      >
                        <ResultsAssetEntry
                          product="semiTransparent"
                          name={asset.name}
                          match={highlightMatches(asset.name, search)}
                          image={asset.thumbnail}
                          creator={
                            asset.creator
                              ? text("By {creator}", {
                                  creator: shortAddress(asset.creator),
                                })
                              : undefined
                          }
                          rarity={
                            isRarity(asset.rarity) ? asset.rarity : undefined
                          }
                        />
                      </button>
                    </li>
                  ))}
                </ul>
              </div>
            );
          })}
        </div>
        {/* The shared web scrollbar: the list hides its own and keeps keyboard and touch scrolling. */}
        <ScrollThumb target={resultsScroller} tone="web" className={styles.resultsThumb} />
        </div>
      )}
    </fieldset>
  );
}
