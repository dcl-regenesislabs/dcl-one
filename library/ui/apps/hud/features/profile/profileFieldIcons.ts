// The mark of each about-me field, shared by the passport's read-only grid and its editor.

import {
  ProfileBirthday,
  ProfileCountry,
  ProfileEmploymentStatus,
  ProfileGender,
  ProfileHobbies,
  ProfileLanguage,
  ProfileProfession,
  ProfilePronouns,
  ProfileRealName,
  ProfileRelationship,
  ProfileSexOrientation,
  type IconProps
} from '@dcl/one-ui'
import type { ProfileInfo } from '@explorer-core/engine/protocol'

// Keyed by every ProfileInfo field, so a field added later does not compile until it has a mark.
export const FIELD_ICONS: Record<keyof ProfileInfo, React.ComponentType<IconProps>> = {
  gender: ProfileGender,
  birthdate: ProfileBirthday,
  pronouns: ProfilePronouns,
  relationship: ProfileRelationship,
  sexualOrientation: ProfileSexOrientation,
  language: ProfileLanguage,
  country: ProfileCountry,
  profession: ProfileProfession,
  employment: ProfileEmploymentStatus,
  hobby: ProfileHobbies,
  realName: ProfileRealName
}
