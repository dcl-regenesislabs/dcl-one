// from: marketplace@f3956826:webapp/src/components/AssetImage/EnsImage/{EnsImage.tsx,utils.ts} (the
// length-banded gradients of a NAME's art)
// Copyright 2020 Metaverse Holdings Ltd. Licensed under the Apache License, Version 2.0.
// A NAME's gradient art, drawn in an item page's preview where a NAME has no image. Cards use ShopNameCard.

import { GeneralDecentraland } from "@dcl/one-ui";
import { LOGOMARK_VIEW_BOX } from "@web-core/status-copy";
import "./namecard.css";

type Gradient = { min: number; max: number; c: [string, string] };

const GRADIENTS: Gradient[] = [
  { min: 2, max: 3, c: ["#C640CD", "#691FA9"] },
  { min: 4, max: 5, c: ["#FF2D55", "#FFBC5B"] },
  { min: 5, max: 6, c: ["#73FFAF", "#1A9850"] },
  { min: 7, max: 8, c: ["#81D1FF", "#3077E1"] },
  { min: 9, max: 10, c: ["#F6C1FF", "#FF4BED"] },
  { min: 11, max: 15, c: ["#FF9EB1", "#FF2D55"] },
];

export function nameGradient(name?: string): string {
  const n = (name || "").length;
  const g = GRADIENTS.find((x) => n >= x.min && n <= x.max) ?? { c: ["#000", "#fff"] as [string, string] };
  return `linear-gradient(135deg, ${g.c[0]} 0%, ${g.c[1]} 100%)`;
}

/**
 * A NAME's art: the gradient its length gives, the logomark, the name and DCL.ETH. `large` draws it in a page's
 * preview, where it stands for the image a NAME doesn't have and reads as `label` (decorative without one).
 */
export function NameArt({ name, large = false, label }: { name: string; large?: boolean; label?: string }) {
  return (
    <span
      className={`shop-namecard__art${large ? " shop-namecard__art--large" : ""}`}
      {...(label ? { role: "img", "aria-label": label } : { "aria-hidden": true })}
      style={{ background: nameGradient(name) }}
    >
      <span className="shop-namecard__mark">
        <GeneralDecentraland size={large ? 64 : 40} viewBox={LOGOMARK_VIEW_BOX} aria-hidden="true" />
      </span>
      <span className="shop-namecard__name">{name}</span>
      <span className="shop-namecard__sub">DCL.ETH</span>
    </span>
  );
}
