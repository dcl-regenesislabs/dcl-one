import type { HTMLAttributes } from 'react'
import { Dropdown } from '../Dropdown/Dropdown'

export type LanguageOption<T extends string = string> = {
  code: T
  /** The language's own name, such as "Español". */
  label: string
  /** The flag drawn before the name. */
  flag?: string
}

export type LanguageDropdownProps<T extends string = string> = Omit<
  HTMLAttributes<HTMLDivElement>,
  'children' | 'onChange' | 'defaultValue'
> & {
  /** The supported languages, in the order the list shows them. */
  languages: readonly LanguageOption<T>[]
  value: T
  onChange: (code: T) => void
  /** Names the control with the current language, e.g. "Change language: English". */
  label: (current: string) => string
}

/**
 * The language selector of the Sites footers: the Dropdown's `language` variant over the supported languages, each
 * with its flag. It opens above its trigger and keeps the Dropdown's keyboard model.
 */
export function LanguageDropdown<T extends string = string>({
  languages,
  value,
  onChange,
  label,
  ...rest
}: LanguageDropdownProps<T>) {
  const current = languages.find((language) => language.code === value)
  return (
    <Dropdown<T>
      {...rest}
      variant="language"
      label={label(current?.label ?? value)}
      labelHidden
      placeholder={value}
      options={languages.map(({ code, label: name, flag }) => ({ value: code, label: name, icon: flag }))}
      value={current ? value : null}
      onChange={onChange}
    />
  )
}
