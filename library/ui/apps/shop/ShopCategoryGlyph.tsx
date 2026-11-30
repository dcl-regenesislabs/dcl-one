import type { IconProps } from '../../foundations/icons/types'
import type { IconName } from '../../../shop/discovery/lib/iconName'
import {
  BackpackCategories,
  BackpackEarrings,
  BackpackEyebrows,
  BackpackEyes,
  BackpackEyewear,
  BackpackFacialHair,
  BackpackFeet,
  BackpackHair,
  BackpackHandwear,
  BackpackHat,
  BackpackHead,
  BackpackHelmet,
  BackpackLowerBody,
  BackpackMask,
  BackpackMouth,
  BackpackSkins,
  BackpackTiara,
  BackpackUpperBody
} from '../../foundations/icons/backpack'
import {
  EmotesDance,
  EmotesFun,
  EmotesGreetings,
  EmotesHorror,
  EmotesMiscellaneous,
  EmotesPoses,
  EmotesReactions,
  EmotesStunt
} from '../../foundations/icons/emotes'
import {
  GeneralCheck,
  GeneralDownArrow,
  GeneralInfoButton,
  GeneralSmartItem
} from '../../foundations/icons/general'
import { ShopCredits } from '../../foundations/icons/shop'

const icons = {
  'cat-accessories': BackpackCategories,
  'cat-earring': BackpackEarrings,
  'cat-eyebrows': BackpackEyebrows,
  'cat-eyes': BackpackEyes,
  'cat-eyewear': BackpackEyewear,
  'cat-facial-hair': BackpackFacialHair,
  'cat-feet': BackpackFeet,
  'cat-hair': BackpackHair,
  'cat-handwear': BackpackHandwear,
  'cat-hat': BackpackHat,
  'cat-head': BackpackHead,
  'cat-helmet': BackpackHelmet,
  'cat-lower': BackpackLowerBody,
  'cat-mask': BackpackMask,
  'cat-mouth': BackpackMouth,
  'cat-skins': BackpackSkins,
  'cat-tiara': BackpackTiara,
  'cat-top-head': BackpackHead,
  'cat-upper': BackpackUpperBody,
  'emote-dance': EmotesDance,
  'emote-fun': EmotesFun,
  'emote-greetings': EmotesGreetings,
  'emote-horror': EmotesHorror,
  'emote-misc': EmotesMiscellaneous,
  'emote-poses': EmotesPoses,
  'emote-reactions': EmotesReactions,
  'emote-stunt': EmotesStunt,
  'chevron-down': GeneralDownArrow,
  credits: ShopCredits,
  smart: GeneralSmartItem,
  info: GeneralInfoButton,
  check: GeneralCheck
} as const

export function ShopCategoryGlyph({ name, ...props }: IconProps & { name: IconName }) {
  const Glyph = Object.prototype.hasOwnProperty.call(icons, name)
    ? icons[name as keyof typeof icons]
    : undefined
  return Glyph ? <Glyph aria-hidden="true" {...props} /> : null
}
