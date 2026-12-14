// The creator's store dashboard (My Store): its sections, drawn from data the host reads and passes in. The host
// (apps/sites) owns the reads, the period and currency it reads them in, the tab in the URL and the flows (issuing
// copies, discounts) the sections open.

export { default as storeStyles } from './MyStore.module.css'
export { StoreAudienceTiles, StoreBuyers, StoreOwners, StoreRoyalties } from './StoreAudience'
export {
  COLLECTIONS_SHOWN,
  issuedDirectly,
  StoreCollectionsPanel,
  StoreSparkline,
  type StoreCollectionDiscount,
  type StoreCollectionHrefs,
  type StoreLinkComponent,
  type StoreLinkProps
} from './StoreCollections'
export {
  StoreDiscountsPanel,
  StoreEndConfirm,
  StorePricingBanner,
  type StoreDiscountRow,
  type StoreDiscountStatus
} from './StoreDiscounts'
export { hasDelta, StoreAmount, StoreCurrencyContext, StoreDelta, StoreMana, StoreTile } from './StoreFigures'
export {
  STORE_TABS,
  StoreCurrencySwitch,
  StoreMasthead,
  StorePerfHead,
  StorePeriodTrigger,
  StoreTabsBar,
  type StoreLinkType,
  type StoreTab
} from './StoreHeader'
export { StoreBestSellers, StoreDuo, StoreRecentSales, StoreTiles, type StoreProfiles } from './StoreOverview'
export { StoreEmpty, StoreNote } from './StorePanel'
export { StoreSalesChart, niceTicks, type ChartSeries } from './StoreSalesChart'
export { StoreSalesPanel, type StoreComparisonRead } from './StoreSalesPanel'
export { StoreSkeleton } from './StoreSkeleton'
export { MAX_COPIES_PER_ISSUE, StoreRewardOwners, type StoreRewardItem } from './StoreRewardOwners'
export { ago, mana, personName, rangeLabel, shortAddress } from './format'
