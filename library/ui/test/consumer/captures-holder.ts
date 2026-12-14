// Takes a capture output folder from another process, as another run would, and holds it until killed; or reports
// why it could not. With `stop-in-emptying`, it stops for good after removing the first entry other than the
// manifest, for the test to kill it there. With `silent`, it says nothing and takes nothing until killed, as one that
// hung would. test/captures.browser.build.test.ts starts it with `node --import tsx`.
import { prepareOut } from '../../captures/capture'

const [out, mode] = process.argv.slice(2)
if (mode === 'silent') await new Promise(() => setInterval(() => undefined, 60_000))
try {
  await prepareOut(out!, {
    onRemove: (entry) => {
      if (mode !== 'stop-in-emptying' || entry === 'manifest.json') return
      process.stdout.write(`removed ${entry}\n`)
      return new Promise<void>(() => setInterval(() => undefined, 60_000))
    }
  })
} catch (error) {
  process.stderr.write(`${(error as Error).message}\n`)
  process.exit(1)
}
process.stdout.write('held\n')
setInterval(() => undefined, 60_000)
