import { ReelsEmpty, ReelsPage } from "@dcl/one-ui";

import { REELS_TITLE } from "../lib/reels-route";
import { homeMeta, publicBase } from "../lib/social-meta";
import type { Route } from "./+types/reels._index";

export function meta({ matches }: Route.MetaArgs) {
  return homeMeta(publicBase(matches), REELS_TITLE);
}

export default function ReelsIndex() {
  return (
    <ReelsPage title={REELS_TITLE}>
      <ReelsEmpty reason="photo" />
    </ReelsPage>
  );
}
