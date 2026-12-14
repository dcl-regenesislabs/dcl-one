import { afterEach, beforeEach, describe, it, expect, vi } from 'vitest';
import { AuthLinkType, ChainId } from '@dcl/schemas';
import type * as SharedFetch from '/shared/fetch';
import { FetchError } from '/shared/fetch';
import { minutes } from '/shared/time';
import { type AuthIdentity, createIdentityKeys } from '/@/lib/identity';
import { DeploymentError, type DeploymentComponentsStatus, type Info } from '/@/lib/deploy';

const ABGEN_REGISTRY = 'https://asset-bundle-registry-abgen.example.org';

const fetchMock = vi.fn();
const fetchWorldLimitsMock = vi.fn();
const fetchReplacedScenesParcelsMock = vi.fn();

vi.mock('/@/config', () => ({
  config: {
    get: (key: string) => (key === 'ASSET_BUNDLE_REGISTRY_ABGEN_URL' ? ABGEN_REGISTRY : ''),
  },
}));

vi.mock('/shared/fetch', async importOriginal => ({
  ...(await importOriginal<typeof SharedFetch>()),
  fetch: (...args: unknown[]) => fetchMock(...args),
}));

vi.mock('dcl-catalyst-client/dist/contracts-snapshots', () => ({
  getCatalystServersFromCache: vi.fn((network: string) => {
    switch (network) {
      case 'sepolia':
        return [
          { address: 'https://peer.decentraland.zone' },
          { address: 'https://peer-ec2.decentraland.zone' },
        ];
      default:
        return [
          { address: 'https://peer.decentraland.org' },
          { address: 'https://peer-ec2.decentraland.org' },
        ];
    }
  }),
}));

const WORLD_LIMITS_TIMEOUT_MS = 5000;

vi.mock('/@/lib/worlds', () => ({
  WORLD_LIMITS_TIMEOUT_MS,
  Worlds: class {
    fetchWorldLimits = fetchWorldLimitsMock;
    fetchReplacedScenesParcels = fetchReplacedScenesParcelsMock;
  },
}));

// Imported after the mocks: `utils` reads the registry hosts from config at module load.
const {
  checkDeploymentStatus,
  deploy,
  fetchDeploymentStatus,
  maxUnansweredPolls,
  RegistryUnansweredError,
  retryDelayInMs,
  fetchWorldSceneSizeLimit,
  getAvailableCatalystServer,
  getGenesisCitySceneSizeLimit,
  getStatusUrl,
} = await import('./utils');

describe('getAvailableCatalystServer', () => {
  it('should return a server for sepolia network', () => {
    const triedServers = new Set<string>();
    const result = getAvailableCatalystServer(triedServers, ChainId.ETHEREUM_SEPOLIA);

    expect(result).toBeDefined();
    expect(typeof result).toBe('string');
  });

  it('should return a server for mainnet network', () => {
    const triedServers = new Set<string>();
    const result = getAvailableCatalystServer(triedServers, ChainId.ETHEREUM_MAINNET);

    expect(result).toBeDefined();
    expect(typeof result).toBe('string');
  });

  it('should exclude tried servers from the selection', () => {
    const triedServers = new Set<string>();
    const firstResult = getAvailableCatalystServer(triedServers, ChainId.ETHEREUM_SEPOLIA);
    triedServers.add(firstResult);
    const secondResult = getAvailableCatalystServer(triedServers, ChainId.ETHEREUM_SEPOLIA);
    triedServers.add(secondResult);

    expect(triedServers).toContain(firstResult);
    expect(triedServers).toContain(secondResult);
  });

  describe('when no servers in cache', () => {
    it('should throw error', () => {
      const triedServers = new Set<string>([
        'https://peer.decentraland.zone',
        'https://peer-ec2.decentraland.zone',
      ]);

      expect(() => getAvailableCatalystServer(triedServers, ChainId.ETHEREUM_SEPOLIA)).toThrow(
        'No available catalyst servers to try',
      );
    });
  });
});

describe('getStatusUrl', () => {
  describe('when the registry is served under a path', () => {
    it('should keep that path in front of the status route', () => {
      expect(getStatusUrl('https://dcl.dev/asset-bundle-registry', 'bafy1').href).toBe(
        'https://dcl.dev/asset-bundle-registry/entities/status/bafy1',
      );
    });
  });

  describe('when the registry URL ends with a slash', () => {
    it('should not double it', () => {
      expect(getStatusUrl('https://dcl.dev/asset-bundle-registry/', 'bafy1').href).toBe(
        'https://dcl.dev/asset-bundle-registry/entities/status/bafy1',
      );
    });
  });

  describe('when the registry is served at the root of its host', () => {
    it('should put the status route at the root', () => {
      expect(getStatusUrl(ABGEN_REGISTRY, 'bafy1').href).toBe(
        `${ABGEN_REGISTRY}/entities/status/bafy1`,
      );
    });
  });
});

describe('fetchDeploymentStatus', () => {
  const SCENE_ID = 'QmScene123';
  const statusUrl = (registry: string) => `${registry}/entities/status/${SCENE_ID}`;
  const requestedUrls = () => fetchMock.mock.calls.map(([url]) => url.toString());

  /** The registry's `/entities/status/:id` body, pending everywhere unless overridden. */
  const registryResponse = (overrides: Record<string, unknown> = {}) => ({
    ok: true,
    status: 200,
    json: () =>
      Promise.resolve({
        complete: false,
        catalyst: 'complete',
        assetBundles: { mac: 'pending', windows: 'pending' },
        lods: { mac: 'pending', windows: 'pending' },
        ...overrides,
      }),
  });

  const bothPlatforms = (status: string) => ({ mac: status, windows: status });

  let identity: AuthIdentity;
  let info: Info;
  let status: DeploymentComponentsStatus;

  beforeEach(() => {
    fetchMock.mockReset();
    identity = {
      ephemeralIdentity: createIdentityKeys(),
      expiration: new Date(),
      authChain: [{ type: AuthLinkType.SIGNER, payload: '0xtest', signature: '' }],
    };
    info = { rootCID: SCENE_ID } as Info;
  });

  describe('when the registry answers with the status', () => {
    beforeEach(async () => {
      fetchMock.mockResolvedValue(registryResponse({ assetBundles: bothPlatforms('complete') }));
      status = await fetchDeploymentStatus(info, identity);
    });

    it('should read the status from the abgen registry in a single request', () => {
      expect(requestedUrls()).toEqual([statusUrl(ABGEN_REGISTRY)]);
    });

    it('should derive both statuses from that response', () => {
      expect(status).toEqual({ catalyst: 'complete', assetBundle: 'complete' });
    });

    it('should sign the request for the path of the status, in lower case', () => {
      const [, { headers }] = fetchMock.mock.calls[0];
      const timestamp = headers['x-identity-timestamp'];

      expect(JSON.parse(headers['x-identity-auth-chain-0'])).toEqual(identity.authChain[0]);
      expect(JSON.parse(headers['x-identity-auth-chain-1'])).toMatchObject({
        type: AuthLinkType.ECDSA_PERSONAL_SIGNED_ENTITY,
        payload: `get:/entities/status/${SCENE_ID.toLowerCase()}:${timestamp}:{}`,
      });
      expect(headers['x-identity-metadata']).toEqual('{}');
    });
  });

  describe('when the registry still reports the lods as pending', () => {
    it('should report the deployment as complete, since lods are not a component', async () => {
      fetchMock.mockResolvedValue(
        registryResponse({
          assetBundles: bothPlatforms('complete'),
          lods: bothPlatforms('pending'),
        }),
      );

      await expect(fetchDeploymentStatus(info, identity)).resolves.toEqual({
        catalyst: 'complete',
        assetBundle: 'complete',
      });
    });
  });

  describe('when the registry does not know the entity yet', () => {
    let cancelErrorBody: ReturnType<typeof vi.fn>;

    beforeEach(() => {
      cancelErrorBody = vi.fn().mockResolvedValue(undefined);
      fetchMock.mockResolvedValue({ ok: false, status: 404, body: { cancel: cancelErrorBody } });
    });

    it('should reject so the caller retries instead of reporting a partial status', async () => {
      await expect(fetchDeploymentStatus(info, identity)).rejects.toThrow(
        'Error fetching deployment status: 404',
      );
    });

    it('should count as an answer from the registry', async () => {
      await expect(fetchDeploymentStatus(info, identity)).rejects.not.toBeInstanceOf(
        RegistryUnansweredError,
      );
    });

    it('should release the error body rather than leave it to the collector', async () => {
      await fetchDeploymentStatus(info, identity).catch(() => undefined);

      expect(cancelErrorBody).toHaveBeenCalled();
    });
  });

  describe('when the registry fails with a server error', () => {
    beforeEach(() => {
      fetchMock.mockResolvedValue({
        ok: false,
        status: 503,
        body: { cancel: vi.fn().mockResolvedValue(undefined) },
      });
    });

    it('should reject as unanswered, naming the registry', async () => {
      const error = await fetchDeploymentStatus(info, identity).catch(e => e);

      expect(error).toBeInstanceOf(RegistryUnansweredError);
      expect(error.registry).toBe(ABGEN_REGISTRY);
    });
  });

  describe('when the request to the registry times out', () => {
    beforeEach(() => {
      fetchMock.mockRejectedValue(new FetchError('REQUEST_TIMEOUT'));
    });

    it('should reject as unanswered', async () => {
      await expect(fetchDeploymentStatus(info, identity)).rejects.toBeInstanceOf(
        RegistryUnansweredError,
      );
    });
  });
});

describe('checkDeploymentStatus', () => {
  const PENDING: DeploymentComponentsStatus = { catalyst: 'complete', assetBundle: 'pending' };
  const COMPLETE: DeploymentComponentsStatus = { catalyst: 'complete', assetBundle: 'complete' };
  const unanswered = () => new RegistryUnansweredError(ABGEN_REGISTRY, new Error('timeout'));
  const notFound = () => new Error('Error fetching deployment status: 404');

  const poll = (
    fetchStatus: () => Promise<DeploymentComponentsStatus>,
    maxRetries = maxUnansweredPolls * 3,
  ) => checkDeploymentStatus(maxRetries, 0, fetchStatus, vi.fn(), () => false);

  describe('when the registry stops answering', () => {
    it('should give it at least 10 minutes before reporting it', () => {
      expect(maxUnansweredPolls * retryDelayInMs).toBeGreaterThanOrEqual(minutes(10));
    });
  });

  describe('when the connection drops for a few minutes and then comes back', () => {
    let fetchStatus: ReturnType<typeof vi.fn>;
    let result: unknown;

    beforeEach(async () => {
      // 18 polls of at least 10 s each: 3 minutes without an answer.
      fetchStatus = vi.fn();
      for (let i = 0; i < 18; i++) fetchStatus.mockRejectedValueOnce(unanswered());
      fetchStatus.mockResolvedValueOnce(COMPLETE);
      result = await poll(fetchStatus).catch(e => e);
    });

    it('should keep tracking the publish until it completes', () => {
      expect(result).toEqual(COMPLETE);
      expect(fetchStatus).toHaveBeenCalledTimes(19);
    });
  });

  describe(`when the registry leaves ${maxUnansweredPolls} polls in a row unanswered`, () => {
    let fetchStatus: ReturnType<typeof vi.fn>;
    let error: unknown;

    beforeEach(async () => {
      fetchStatus = vi.fn().mockRejectedValue(unanswered());
      error = await poll(fetchStatus).catch(e => e);
    });

    it('should stop polling', () => {
      expect(fetchStatus).toHaveBeenCalledTimes(maxUnansweredPolls);
    });

    it('should report the registry as unreachable', () => {
      expect(error).toBeInstanceOf(DeploymentError);
      expect((error as DeploymentError).name).toBe('REGISTRY_UNREACHABLE');
    });
  });

  describe('when an answer comes between unanswered polls', () => {
    it('should start counting again and keep polling', async () => {
      const fetchStatus = vi.fn();
      for (let i = 0; i < maxUnansweredPolls - 1; i++)
        fetchStatus.mockRejectedValueOnce(unanswered());
      fetchStatus.mockResolvedValueOnce(PENDING);
      for (let i = 0; i < maxUnansweredPolls - 1; i++)
        fetchStatus.mockRejectedValueOnce(unanswered());
      fetchStatus.mockResolvedValueOnce(COMPLETE);

      await expect(poll(fetchStatus)).resolves.toEqual(COMPLETE);
    });
  });

  describe('when the registry keeps answering that it does not know the deployment yet', () => {
    it('should keep polling until the retries run out', async () => {
      const fetchStatus = vi.fn().mockRejectedValue(notFound());

      const error = await poll(fetchStatus, maxUnansweredPolls + 2).catch(e => e);

      expect(fetchStatus).toHaveBeenCalledTimes(maxUnansweredPolls + 2);
      expect(error.name).toBe('MAX_RETRIES');
    });
  });
});

const MiB = 1024 * 1024;

describe('getGenesisCitySceneSizeLimit', () => {
  it('should allow 15 MiB per parcel', () => {
    expect(getGenesisCitySceneSizeLimit(3)).toBe(3 * 15 * MiB);
  });
});

describe('fetchWorldSceneSizeLimit', () => {
  const PARCELS = ['0,0', '0,1', '1,0', '1,1'];

  let limit: number | null;

  beforeEach(() => {
    fetchWorldLimitsMock.mockReset();
    fetchReplacedScenesParcelsMock.mockReset();
  });

  describe('when the scene replaces deployed scenes', () => {
    beforeEach(async () => {
      fetchReplacedScenesParcelsMock.mockResolvedValueOnce([
        ['5,5', '0,1', '0,0'],
        ['1,1', '2,1'],
      ]);
      fetchWorldLimitsMock.mockResolvedValueOnce({ maxSceneSizeInBytes: 200 * MiB });
      limit = await fetchWorldSceneSizeLimit('name.dcl.eth', PARCELS);
    });

    it("should look up the scenes overlapping the scene's parcels", () => {
      expect(fetchReplacedScenesParcelsMock).toHaveBeenCalledWith(
        'name.dcl.eth',
        PARCELS,
        expect.any(AbortSignal),
      );
    });

    it('should ask for the limits with one shared parcel per replaced scene', () => {
      expect(fetchWorldLimitsMock).toHaveBeenCalledWith(
        'name.dcl.eth',
        ['0,1', '1,1'],
        expect.any(AbortSignal),
      );
    });

    it('should bound both requests with the same deadline', () => {
      expect(fetchWorldLimitsMock.mock.calls[0][2]).toBe(
        fetchReplacedScenesParcelsMock.mock.calls[0][2],
      );
    });

    it("should use the server's scene size limit", () => {
      expect(limit).toBe(200 * MiB);
    });
  });

  describe('when the scene replaces no deployed scene', () => {
    beforeEach(async () => {
      fetchReplacedScenesParcelsMock.mockResolvedValueOnce([]);
      fetchWorldLimitsMock.mockResolvedValueOnce({ maxSceneSizeInBytes: 200 * MiB });
      limit = await fetchWorldSceneSizeLimit('name.dcl.eth', PARCELS);
    });

    it("should ask for the limits with one of the scene's parcels", () => {
      expect(fetchWorldLimitsMock).toHaveBeenCalledWith(
        'name.dcl.eth',
        ['0,0'],
        expect.any(AbortSignal),
      );
    });
  });

  describe('when the world is emptied before deploying', () => {
    beforeEach(async () => {
      fetchWorldLimitsMock.mockResolvedValueOnce({ maxSceneSizeInBytes: 200 * MiB });
      limit = await fetchWorldSceneSizeLimit('name.dcl.eth', PARCELS, { replacesWorld: true });
    });

    it('should not look up the overlapping scenes', () => {
      expect(fetchReplacedScenesParcelsMock).not.toHaveBeenCalled();
    });

    it('should ask for the limit without parcels, which credits back the whole world', () => {
      expect(fetchWorldLimitsMock).toHaveBeenCalledWith(
        'name.dcl.eth',
        [],
        expect.any(AbortSignal),
      );
    });

    it("should use the server's scene size limit", () => {
      expect(limit).toBe(200 * MiB);
    });
  });

  describe('when the replaced scenes cannot be looked up', () => {
    beforeEach(async () => {
      fetchReplacedScenesParcelsMock.mockResolvedValueOnce(null);
      limit = await fetchWorldSceneSizeLimit('name.dcl.eth', PARCELS);
    });

    it('should not ask for the limits', () => {
      expect(fetchWorldLimitsMock).not.toHaveBeenCalled();
    });

    it('should report the limit as unknown', () => {
      expect(limit).toBeNull();
    });
  });

  describe('when the worlds server cannot report its limits', () => {
    beforeEach(async () => {
      fetchReplacedScenesParcelsMock.mockResolvedValueOnce([]);
      fetchWorldLimitsMock.mockResolvedValueOnce(null);
      limit = await fetchWorldSceneSizeLimit('name.dcl.eth', PARCELS);
    });

    it('should report the limit as unknown', () => {
      expect(limit).toBeNull();
    });
  });

  describe('when the lookup uses most of the deadline and the limits request never answers', () => {
    let limitsSignal: AbortSignal;
    let request: Promise<number | null>;

    beforeEach(async () => {
      vi.useFakeTimers();
      fetchReplacedScenesParcelsMock.mockImplementationOnce(
        () => new Promise(resolve => setTimeout(() => resolve([]), WORLD_LIMITS_TIMEOUT_MS - 1000)),
      );
      fetchWorldLimitsMock.mockImplementationOnce(
        (_worldName: string, _parcels: string[], signal: AbortSignal) => {
          limitsSignal = signal;
          return new Promise(resolve => signal.addEventListener('abort', () => resolve(null)));
        },
      );
      request = fetchWorldSceneSizeLimit('name.dcl.eth', PARCELS);
      await vi.advanceTimersByTimeAsync(WORLD_LIMITS_TIMEOUT_MS);
      limit = await request;
    });

    afterEach(() => {
      vi.useRealTimers();
    });

    it('should abort the limits request when the shared deadline elapses, not 5 s after it started', () => {
      expect({ aborted: limitsSignal.aborted, limit }).toEqual({ aborted: true, limit: null });
    });
  });
});

describe('deploy', () => {
  const URL = 'http://localhost:4000/api';
  const PAYLOAD = { address: '0xabc', authChain: [], chainId: ChainId.ETHEREUM_MAINNET };

  let cancelBody: ReturnType<typeof vi.fn>;

  beforeEach(async () => {
    cancelBody = vi.fn(async () => undefined);
    fetchMock.mockReset();
    fetchMock.mockResolvedValue({ ok: true, status: 200, body: { cancel: cancelBody } });
    await deploy(URL, PAYLOAD);
  });

  it('should give the blocking request far longer than an upload of a large scene takes', () => {
    const [, , timeoutMs] = fetchMock.mock.calls[0];
    expect(timeoutMs).toBeGreaterThanOrEqual(30 * 60 * 1000);
  });

  it('should release the unread response body', () => {
    expect(cancelBody).toHaveBeenCalled();
  });
});
