// The mock HUD's Credits (?mock=1): a fixed balance, so the surfaces that show it can be seen without a shell.
// It shows for the mock's guest too, where a real host answers a guest no balance and nothing shows.
import type { HostCredits } from '@explorer-core/hostContract'

export const mockCredits: HostCredits = {
  balance: async () => 1250,
  onChange: () => () => undefined
}
