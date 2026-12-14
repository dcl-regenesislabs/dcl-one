// Whether the opened photo's info panel is shown: kept from one opened photo to the next, until the page reloads.

let open = true

export const infoPanelKeptOpen = (): boolean => open

export function keepInfoPanelOpen(value: boolean): void {
  open = value
}
