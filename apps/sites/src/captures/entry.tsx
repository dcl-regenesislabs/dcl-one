// Sites' capture page: mounts one buy flow (flows.tsx), or one view of the checkout kit (kit.tsx), at a time for library/ui's
// capture runner, which drives it.
import "@dcl/one-ui/foundations/colors/colors.css";
import "@dcl/one-ui/foundations/spacing/spacing.css";
import "@dcl/one-ui/foundations/layout/layout.css";
import "@dcl/one-ui/apps/sites/profile-tokens.css";
import "@dcl/one-ui/apps/sites/inter.css";
import "../routes/app.css";
import { useLayoutEffect } from "react";
import { createRoot } from "react-dom/client";
import { CONTROLS, FLOWS } from "./flows";
import { KIT, kitNode } from "./kit";
import { buyWorld } from "./scenario";

function Mounted({ children, onMounted }: { children: React.ReactNode; onMounted: () => void }) {
  useLayoutEffect(onMounted, [onMounted]);
  return children;
}

// Drawn as on a device without WebGL: the item preview is its thumbnail. Its 3D scene is another site's frame drawn by
// the GPU, which a capture can neither serve nor hold still.
Reflect.deleteProperty(window, "WebGLRenderingContext");

const root = createRoot(document.getElementById("root")!);

// With `?controls`, the effects' negative controls instead of the buy flows; with `?kit`, the checkout kit's views.
const search = new URLSearchParams(location.search);
const kit = search.has("kit");
const flows = search.has("controls") ? CONTROLS : FLOWS;

window.captureFlows = () => (kit ? KIT : flows.map(({ scenario: _scenario, ...info }) => info));
window.captureMount = (id) => {
  // An unknown kit view throws in the executor: the promise rejects, as for an unknown flow.
  if (kit) return new Promise<void>((resolve) => root.render(<Mounted onMounted={resolve}>{kitNode(id)}</Mounted>));
  const flow = flows.find((candidate) => candidate.id === id);
  if (!flow) return Promise.reject(new Error(`No capture flow ${id}`));
  const world = buyWorld(flow.scenario());
  window.captureRelease = world.release;
  window.captureHandoffs = world.handoffs;
  window.captureEffects = world.effects;
  return new Promise<void>((resolve) => root.render(<Mounted onMounted={resolve}>{world.node}</Mounted>));
};
