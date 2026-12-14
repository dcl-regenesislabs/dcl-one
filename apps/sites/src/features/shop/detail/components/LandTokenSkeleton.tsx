// The LAND page while it loads, in the page's own layout (breadcrumb, the preview, land-info), so nothing jumps when
// the LAND arrives. Its own module, so the item page can show it before the LAND page's code has loaded.
import { Skeleton } from "@dcl/one-ui";
import "./landbranch.css";
import "./landpdp.css";

const bar = (width: number | string, height: number) => <Skeleton tone="neutral" style={{ width, height, borderRadius: 6 }} />;

export default function LandTokenSkeleton() {
  return (
    <div className="shop-landtoken shop-landpdp" data-testid="land-branch" data-state="loading" aria-busy="true">
      <nav className="shop-landpdp__crumbs" aria-hidden="true">
        {bar(200, 14)}
      </nav>
      <div className="shop-landpdp__hero">
        <div className="shop-landpdp__preview" data-testid="land-preview-skeleton">
          <Skeleton tone="neutral" style={{ position: "absolute", inset: 0, width: "100%", height: "100%", borderRadius: "inherit" }} />
        </div>
        <div className="shop-landpdp__info" aria-hidden="true">
          {bar("72%", 40)}
          <div className="shop-landpdp__tags">
            {bar(140, 26)}
            {bar(96, 26)}
          </div>
          {bar("90%", 18)}
          {bar("60%", 18)}
          {bar("75%", 18)}
          <hr className="shop-landpdp__divider" />
          {bar(160, 32)}
          {bar("100%", 56)}
          {bar("100%", 56)}
        </div>
      </div>
    </div>
  );
}
