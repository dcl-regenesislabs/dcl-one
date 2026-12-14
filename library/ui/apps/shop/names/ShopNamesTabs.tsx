// The web Shop's NAMEs pills (DCL-ONE Figma category-filters, category=names): UNIQUE NAME, a NAME to register,
// and RESALE NAME, the NAMEs others resell. A TabsBar of pill-icon-text Tabs.

import { MaskIcon } from '../../../components/MaskIcon/MaskIcon'
import { Tabs } from '../../../components/Tabs/Tabs'
import { TabsBar } from '../../../components/TabsBar/TabsBar'
import uniqueIcon from '../assets/names/web/pill-unique.svg'
import resaleIcon from '../assets/names/web/pill-resale.svg'

export type ShopNamesSection = 'unique' | 'resale'

export type ShopNamesTabsProps = {
  section: ShopNamesSection
  onSection: (section: ShopNamesSection) => void
  /** Offers RESALE NAME. Without it (no Marketplace) the row holds UNIQUE NAME alone. */
  resale: boolean
}

export function ShopNamesTabs({ section, onSection, resale }: ShopNamesTabsProps) {
  return (
    <TabsBar label="NAMEs" variant="pillIcon" data-testid="names-tabs">
      <Tabs
        variant="pillIcon"
        icon={<MaskIcon src={uniqueIcon} size={24} />}
        label="Unique NAME"
        selected={section === 'unique'}
        onClick={() => onSection('unique')}
      />
      {resale ? (
        <Tabs
          variant="pillIcon"
          icon={<MaskIcon src={resaleIcon} size={24} />}
          label="Resale NAME"
          selected={section === 'resale'}
          onClick={() => onSection('resale')}
        />
      ) : null}
    </TabsBar>
  )
}
