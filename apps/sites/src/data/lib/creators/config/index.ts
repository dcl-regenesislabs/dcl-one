import { Env, createEnvConfig, isNodeEnvUnknown, resolveEnv } from './env'
import dev from './env/dev.json'
import prod from './env/prd.json'
import stg from './env/stg.json'

export { Env } from './env'

// A build is production unless `VITE_CREATORS_ENV` says otherwise; the dev server uses the development services.
const fallback =
  resolveEnv({ host: '', search: `?env=${import.meta.env.VITE_CREATORS_ENV ?? ''}` }, import.meta.env.DEV ? Env.DEVELOPMENT : Env.PRODUCTION)

const BY_ENV = {
  [Env.DEVELOPMENT]: dev,
  [Env.STAGING]: stg,
  [Env.PRODUCTION]: prod
}

/** The page's environment: its node's network on a deployed host, else the one `?env=` names. */
export const config = createEnvConfig(
  BY_ENV,
  typeof window === 'undefined'
    ? fallback
    : resolveEnv(window.location, fallback, window.__DCL_PUBLIC__?.nodeNetworkId)
)

/** Whether this page's node has not told which network it works on, so nothing here knows which chain to sign for. */
export const nodeEnvUnknown =
  typeof window !== 'undefined' && isNodeEnvUnknown(window.location, window.__DCL_PUBLIC__?.nodeNetworkId)

/** The query string at call time: campaign params and analytics page context must follow the current URL. */
export const currentSearch = (): string => (typeof window === 'undefined' ? '' : window.location.search)
