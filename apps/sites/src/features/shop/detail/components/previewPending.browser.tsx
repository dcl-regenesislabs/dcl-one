// The tokens the Sites root loads.
import "@dcl/one-ui/foundations/colors/colors.css";
import "@dcl/one-ui/foundations/spacing/spacing.css";
import "@dcl/one-ui/foundations/layout/layout.css";
import { createRoot } from "react-dom/client";
import { PreviewSurface } from "@dcl/one-ui/apps/shop/preview";

// The item page's preview while its 3D preview loads under the item's thumbnail: the spinner and its text over the
// Shop's blue, where the hidden preview would draw.
const THUMB = "data:image/svg+xml," + encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect width="10" height="10" fill="#888"/></svg>');

createRoot(document.getElementById("root")!).render(
  <div style={{ position: "relative", width: 860, height: 620, background: "rgb(76, 118, 201)" }}>
    <PreviewSurface status="loading" name="Darkmatter" thumbnail={THUMB} overlay loading={false} unavailable={false}>
      <div />
    </PreviewSurface>
  </div>,
);
