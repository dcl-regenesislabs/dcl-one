// Type-checks the capture page's entry, which tsconfig.json reaches only through here: it mounts the page when
// imported, so no test imports it. This file is never run.
import '../captures/entry'
