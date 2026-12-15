export enum Env {
  DEVELOPMENT = 'dev',
  STAGING = 'stg',
  PRODUCTION = 'prod'
}

const ENV_BY_NAME: Record<string, Env> = {
  dev: Env.DEVELOPMENT,
  development: Env.DEVELOPMENT,
  zone: Env.DEVELOPMENT,
  stg: Env.STAGING,
  staging: Env.STAGING,
  today: Env.STAGING,
  prod: Env.PRODUCTION,
  production: Env.PRODUCTION,
  org: Env.PRODUCTION
}

const LOCAL_HOSTS = ['localhost', '127.0.0.1', '0.0.0.0', '[::1]']
const PRIVATE_IPV4 = /^(?:10|127)\.|^192\.168\.|^169\.254\.|^172\.(?:1[6-9]|2\d|3[01])\./
const PRIVATE_IPV6 = /^\[(?:fe[89ab]|f[cd])/

/** Whether `host`, port and trailing dot already off, is a name only this machine or its network answers. */
export function isLocalName(name: string): boolean {
  if (!name || LOCAL_HOSTS.includes(name) || name.endsWith('.localhost') || name.endsWith('.local')) return true
  if (name.startsWith('[')) return PRIVATE_IPV6.test(name)
  return !name.includes('.') || PRIVATE_IPV4.test(name)
}

/**
 * Whether the page served at `host` takes its environment from the network its node answers.
 * @returns false for a local, private or link-local address, an mDNS name, a single-label name and no host at all,
 *   where the environment is picked by hand; true for every other host
 */
export function followsNodeNetwork(host: string): boolean {
  return !isLocalName(host.replace(/:\d+$/, '').toLowerCase().replace(/\.$/, ''))
}

const ENV_BY_NETWORK_ID: Record<number, Env> = { 1: Env.PRODUCTION, 11155111: Env.DEVELOPMENT }

/** Whether the page follows its node's network and the node has not told which one it works on. */
export function isNodeEnvUnknown(location: Pick<Location, 'host'> | undefined, nodeNetworkId?: number): boolean {
  return !!location && followsNodeNetwork(location.host) && !ENV_BY_NETWORK_ID[nodeNetworkId ?? 0]
}

/**
 * The environment for this page load.
 * @param nodeNetworkId the node's Ethereum network: 1 production, 11155111 development
 * @returns on a host that follows its node, that network's environment, or `fallback` while it is unknown, `?env=`
 *   ignored either way; elsewhere `?env=`, then `fallback`
 */
export function resolveEnv(
  location: Pick<Location, 'host' | 'search'> | undefined,
  fallback: Env,
  nodeNetworkId?: number
): Env {
  if (!location) return fallback
  if (followsNodeNetwork(location.host)) return ENV_BY_NETWORK_ID[nodeNetworkId ?? 0] ?? fallback
  const requested = new URLSearchParams(location.search).get('env')?.toLowerCase()
  return (requested && ENV_BY_NAME[requested]) || fallback
}

export type EnvConfig = {
  get: (name: string, defaultValue?: string) => string
  is: (env: Env) => boolean
  getEnv: () => Env
}

/** The values of one environment, read by name. */
export function createEnvConfig(configByEnv: Partial<Record<Env, Record<string, string>>>, env: Env): EnvConfig {
  const values = configByEnv[env]
  return {
    get: (name, defaultValue = '') => {
      if (!values) throw new Error(`Could not find a config for env=${env}`)
      return name in values ? values[name] : defaultValue
    },
    is: candidate => env === candidate,
    getEnv: () => env
  }
}
