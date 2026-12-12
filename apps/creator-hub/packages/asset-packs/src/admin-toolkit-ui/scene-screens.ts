import { serviceUrl, wrapSignedFetch } from './fetch-utils';

/** A screen as the server keeps it: the fields of the bus's state messages. */
export type StoredScreen = {
  entity: number;
  src: string;
  playing?: boolean;
  volume?: number;
  loop?: boolean;
  source?: 'live' | 'dcl-cast';
};

/**
 * The server's copy of what an admin put on each screen. The bus hands a screen's state to a
 * client that starts later through a request another client answers, which needs an admin's
 * client running the scene at that moment. The server answers without one.
 */
export interface SceneScreenStore {
  /** The screens an admin set in this deployment. `null`: the server did not answer. */
  read(): Promise<StoredScreen[] | null>;
  /** Stores a screen. `false`: the server did not take it. */
  write(screen: StoredScreen): Promise<boolean>;
}

const url = () => serviceUrl('comms-gatekeeper', '/scene-screens');

export const sceneScreenStore: SceneScreenStore = {
  async read() {
    const [error, body] = await wrapSignedFetch<{ screens?: StoredScreen[] }>({ url: url() });
    if (error !== null || !Array.isArray(body?.screens)) return null;
    return body.screens.filter(
      screen => Number.isInteger(screen?.entity) && typeof screen.src === 'string',
    );
  },
  async write(screen) {
    const [error] = await wrapSignedFetch({
      url: url(),
      init: { method: 'PUT', headers: {}, body: JSON.stringify(screen) },
    });
    return error === null;
  },
};
