import "@dcl/one-ui/foundations/colors/colors.css";
import { createRoot } from "react-dom/client";
import { SectionSubnav, SiteLayout } from "@dcl/one-ui";
import layout from "./SitesLayout.module.css";
import topBar from "./SitesTopBar.module.css";

document.body.style.margin = "0";
const root = createRoot(document.getElementById("root")!);

Object.assign(window, {
  // `menu` puts a blurred menu inside the sub nav, hanging under it as the Shop's search suggestions do.
  renderPage(section: boolean, { menu = false, className }: { menu?: boolean; className?: string } = {}) {
    root.render(
      <SiteLayout className={layout.root} navigation={<header className={topBar.root} />}>
        {section ? (
          <SectionSubnav className={className}>
            {menu ? <div data-menu="" style={{ position: "absolute", top: "100%", left: 0, width: 200, height: 200, backdropFilter: "blur(4px)" }} /> : null}
          </SectionSubnav>
        ) : null}
        <div style={{ height: 3000 }} />
      </SiteLayout>,
    );
  },
});
