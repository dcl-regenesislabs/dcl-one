// from: shop@2d3bf62:app/src/pages/Overview.tsx (Carousel), app/src/components/CardCarousel/CardCarousel.tsx,
//       app/src/components/CollectionCarousel/CollectionCarousel.tsx, app/src/styles/row.styles.ts

import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { Link } from "react-router";

import { t } from "@shop/discovery/intl";
import type { CatalogItem } from "@shop/discovery/lib/catalogItem";
import { listingKey } from "@shop/discovery/lib/listingKey";
import { railPageCount, railPageFromScroll } from "@shop/discovery/lib/pagedRail";
import AssetCard, { type CardSource } from "./AssetCard";
import { NavArrow, PaginationDots, ShopCardSkeleton, ShopSkeletonCards, TextArrow } from "@dcl/one-ui";
import "./rail.css";

const SKELETON_COUNT = 6;

export type RailProps = {
  title: ReactNode;
  items: CatalogItem[];
  loading?: boolean;
  source?: CardSource;
  viewAllTo?: string;
  testId?: string;
  /** "collection": the item page's collection carousel, with its larger title and arrows. */
  variant?: "collection";
  /** The caller's own spacing around the rail. */
  className?: string;
  renderItem?: (item: CatalogItem, index: number) => ReactNode;
  headerExtra?: ReactNode;
  /** Its cards carry a note (Suggested's reasons): each skeleton sits in a suggested cell and keeps the note's room. */
  notes?: boolean;
};

export default function Rail({ title, items, loading = false, source = "grid", viewAllTo, testId, renderItem, headerExtra, variant, className, notes = false }: RailProps) {
  const trackRef = useRef<HTMLDivElement>(null);
  const [pageCount, setPageCount] = useState(1);
  const [page, setPage] = useState(0);
  const count = loading ? SKELETON_COUNT : items.length;

  const measure = useCallback(() => {
    const el = trackRef.current;
    if (!el || el.clientWidth <= 0) return;
    setPageCount(railPageCount(el.scrollWidth, el.clientWidth));
    setPage(railPageFromScroll(el.scrollLeft, el.scrollWidth, el.clientWidth));
  }, []);

  useEffect(() => {
    measure();
    const el = trackRef.current;
    if (!el) return;
    const onScroll = () => setPage(railPageFromScroll(el.scrollLeft, el.scrollWidth, el.clientWidth));
    el.addEventListener("scroll", onScroll, { passive: true });
    window.addEventListener("resize", measure);
    return () => {
      el.removeEventListener("scroll", onScroll);
      window.removeEventListener("resize", measure);
    };
  }, [measure, count]);

  const scrollToPage = useCallback(
    (p: number) => {
      const el = trackRef.current;
      if (!el) return;
      const target = Math.max(0, Math.min(pageCount - 1, p));
      el.scrollTo?.({ left: target * el.clientWidth, behavior: "smooth" });
    },
    [pageCount],
  );

  const showControls = !loading && pageCount > 1;
  const label = typeof title === "string" ? title : undefined;

  return (
    <section className={className ? `shop-rail ${className}` : "shop-rail"} data-testid={testId} data-variant={variant} aria-label={label}>
      <header className="shop-rail__head">
        <h2 className="shop-rail__title">{title}</h2>
        {headerExtra}
        {viewAllTo ? <TextArrow as={Link} to={viewAllTo} className="shop-rail__all" label={t("overview.viewAll")} size="sm" /> : null}
      </header>
      <div className="shop-rail__viewport">
        {showControls ? (
          <NavArrow className="shop-rail__arrow" data-side="left" direction="left" onClick={() => scrollToPage(page - 1)} disabled={page <= 0} aria-label={t("overview.previous")} />
        ) : null}
        <div className="shop-rail__track" ref={trackRef} aria-busy={loading || undefined}>
          {loading ? (
            notes ? (
              Array.from({ length: SKELETON_COUNT }, (_, i) => (
                <div className="shop-suggested" key={i}>
                  <ShopCardSkeleton variant="catalogue" note data-testid="skeleton-card" />
                </div>
              ))
            ) : (
              <ShopSkeletonCards count={SKELETON_COUNT} />
            )
          ) : (
            items.map((item, i) => (
              <div className="shop-rail__cell" key={listingKey(item)}>
                {renderItem ? renderItem(item, i) : <AssetCard item={item} source={source} position={i} />}
              </div>
            ))
          )}
        </div>
        {showControls ? (
          <NavArrow className="shop-rail__arrow" data-side="right" direction="right" onClick={() => scrollToPage(page + 1)} disabled={page >= pageCount - 1} aria-label={t("overview.next")} />
        ) : null}
      </div>
      {showControls ? (
        <PaginationDots
          className="shop-rail__dots"
          count={pageCount}
          current={page}
          onSelect={scrollToPage}
          label={t("overview.carouselPages", { title: label ?? "" })}
          pageLabel={(n) => t("overview.goToPage", { page: n })}
        />
      ) : (
        <div className="shop-rail__dots" aria-hidden data-testid="rail-dots-reserved" />
      )}
    </section>
  );
}
