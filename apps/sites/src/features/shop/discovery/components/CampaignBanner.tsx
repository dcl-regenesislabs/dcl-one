// from: shop@2d3bf62:app/src/components/CampaignBanner/CampaignBanner.tsx, app/src/hooks/useCampaignHero.ts

import type { CampaignHero } from "@web-core/shop-campaign";
import "./campaignbanner.css";

export default function CampaignBanner({ banner, iapMode = false }: { banner: CampaignHero | null; iapMode?: boolean }) {
  if (!banner) return null;
  return (
    <section
      className="shop-campaign"
      data-testid="campaign-banner"
      aria-label={banner.title}
      style={banner.desktopImage ? ({ ["--banner-art" as string]: `url("${banner.desktopImage.replace(/"/g, "%22")}")` }) : undefined}
    >
      {banner.desktopImage ? (
        <picture>
          <source media="(max-width: 768px)" srcSet={banner.mobileImage} />
          <img className="shop-campaign__bg" src={banner.desktopImage} alt="" />
        </picture>
      ) : null}
      <div className="shop-campaign__inner">
        <h2 data-testid="campaign-banner-title">{banner.title}</h2>
        {!iapMode && banner.cta ? (
          <a className="shop-campaign__cta" href={banner.cta.href} data-testid="campaign-banner-cta">
            {banner.cta.label}
          </a>
        ) : null}
      </div>
    </section>
  );
}
