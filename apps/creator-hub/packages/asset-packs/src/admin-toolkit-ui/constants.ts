import { getDomain } from './fetch-utils';

export const getContentUrl = () => `https://builder-items.decentraland.${getDomain()}`;
export const getRewardsServerUrl = () => `https://rewards.decentraland.${getDomain()}`;

/** Where the panel's pictures are hosted (uploaded under `admin_toolkit/assets/` by `scripts/upload.ts`). */
export const getAssetsUrl = () => `${getContentUrl()}/admin_toolkit/assets`;
