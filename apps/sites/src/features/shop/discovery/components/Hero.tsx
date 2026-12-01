import { ShopCreatorBadge } from '@dcl/one-ui'
import { shortAddress } from '@shop/model/address'
import { t } from '@shop/discovery/intl'
import { SHOP_BASE } from '@shop/route-aliases'
import { useProfile } from '@ui/shop/discovery/hooks'
import { ShopRouteLink } from '@/features/shop/components/ShopRouteLink'

export function CreatorBadge({ address, link = true, prefix = false, textOnly = false }: { address: string; link?: boolean; prefix?: boolean; textOnly?: boolean }) {
  const profile = useProfile(address)
  const name = profile?.name || shortAddress(address)
  return <ShopCreatorBadge name={prefix ? t('collection.by', {name}) : name} textOnly={textOnly} picture={profile?.picture} href={link ? `${SHOP_BASE}/items/creator/${address}` : undefined} linkComponent={ShopRouteLink} />
}
