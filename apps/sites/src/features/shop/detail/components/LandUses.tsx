// Figma `land-uses` on the LAND page: What can you do with a Land? Four uses, one row on a desktop and 2 × 2 on a phone.
import { GeneralCalendar, GeneralColorPalette, MenusCommunity } from "@dcl/one-ui";
import buildIcon from "./landbranch-assets/build-metaverse.svg";

export default function LandUses() {
  return (
    <section className="shop-landpdp__uses" aria-labelledby="land-uses-title">
      <h2 id="land-uses-title" className="shop-landpdp__uses-title">
        What can you do with a Land?
      </h2>
      <ul className="shop-landpdp__uses-list">
        <li>
          <img src={buildIcon} alt="" width={40} height={40} />
          Build experiences
        </li>
        <li>
          <GeneralCalendar size={40} aria-hidden="true" />
          Host events
        </li>
        <li>
          <MenusCommunity size={40} aria-hidden="true" />
          Create a community
        </li>
        <li>
          <GeneralColorPalette size={40} aria-hidden="true" />
          Showcase your creations
        </li>
      </ul>
    </section>
  );
}
