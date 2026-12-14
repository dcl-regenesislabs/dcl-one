// from: ui@8a63476:src/components/Footer/{Footer.tsx,Footer.css} (the one-row Marketplace footer),
//       src/assets/{discord,reddit,github,twitter}.svg
// Copyright 2020 Metaverse Holdings Ltd. Licensed under the Apache License, Version 2.0.

import "./marketchrome.css";

const LINKS = [
  { label: "Home", href: "/" },
  { label: "Privacy Policy", href: "/privacy" },
  { label: "Terms of Use", href: "/terms" },
  { label: "Content Policy", href: "/content-policy" },
  { label: "Code of Ethics", href: "/ethics" },
];

const SOCIAL = [
  { name: "Discord", kind: "discord", href: "https://dcl.gg/discord" },
  { name: "Reddit", kind: "reddit", href: "https://reddit.com/r/decentraland" },
  { name: "GitHub", kind: "github", href: "https://github.com/decentraland" },
  { name: "X", kind: "twitter", href: "https://x.com/decentraland" },
];

export function MarketFooter() {
  return (
    <footer className="shop-mfooter" data-testid="market-footer">
      <div className="shop-mfooter__main">
        <span className="shop-mfooter__lang">
          <span aria-hidden="true">🇬🇧</span>
          English
          <span className="shop-mfooter__caret" aria-hidden="true" />
        </span>
        <nav className="shop-mfooter__links" aria-label="Legal">
          {LINKS.map((l) => (
            <a key={l.label} href={l.href}>
              {l.label}
            </a>
          ))}
        </nav>
      </div>
      <div className="shop-mfooter__secondary">
        <div className="shop-mfooter__social">
          {SOCIAL.map((s) => (
            <a key={s.kind} href={s.href} target="_blank" rel="noopener noreferrer" aria-label={s.name}>
              <i className="shop-mfooter__icon" data-kind={s.kind} />
            </a>
          ))}
        </div>
        <span className="shop-mfooter__copy">&copy; {new Date().getFullYear()} Decentraland</span>
      </div>
    </footer>
  );
}
