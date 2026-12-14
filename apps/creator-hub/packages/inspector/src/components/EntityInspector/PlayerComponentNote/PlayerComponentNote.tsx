import type { ReactNode } from 'react';

import { withSdk } from '../../../hoc/withSdk';
import type { SdkContextValue } from '../../../lib/sdk/context';
import { Message, MessageType } from '../../ui/Message';

import styles from './PlayerComponentNote.module.css';

type Props = {
  children: ReactNode;
  /** The smart item that writes the same component on the Player when the scene starts. */
  smartItem: { name: string; script: string };
};

/** Whether an entity of the scene runs `script`, a smart item's script file. */
export function sceneRunsScript(sdk: SdkContextValue, script: string): boolean {
  for (const [, value] of sdk.engine.getEntitiesWith(sdk.components.Script)) {
    if (value.value.some($ => $.path === script || $.path.endsWith(`/${script}`))) return true;
  }
  return false;
}

/**
 * The note under a Player component's panel, and a warning when a smart item of the scene
 * replaces the panel's values as the scene starts.
 */
export const PlayerComponentNote = withSdk<Props>(({ sdk, children, smartItem }) => (
  <>
    <p className={styles.note}>{children}</p>
    {sceneRunsScript(sdk, smartItem.script) && (
      <Message
        type={MessageType.WARNING}
        text={`This scene has a ${smartItem.name} smart item. It sets this component when the scene starts, and its values replace the ones here.`}
      />
    )}
  </>
));
