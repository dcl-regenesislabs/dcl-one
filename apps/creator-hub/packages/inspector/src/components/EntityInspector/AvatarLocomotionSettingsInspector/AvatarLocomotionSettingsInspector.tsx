import { useCallback, useState } from 'react';
import type { PBAvatarLocomotionSettings } from '@dcl/ecs';

import { withSdk } from '../../../hoc/withSdk';
import { useHasComponent } from '../../../hooks/sdk/useHasComponent';
import { useComponentValue } from '../../../hooks/sdk/useComponentValue';
import { analytics, Event } from '../../../lib/logic/analytics';
import { CoreComponents } from '../../../lib/sdk/components';
import { Block } from '../../Block';
import { Container } from '../../Container';
import { InfoTooltip, TextField } from '../../ui';
import { PlayerComponentNote } from '../PlayerComponentNote';
import type { LocomotionKey } from './utils';
import { LOCOMOTION_GROUPS, setLocomotionSetting } from './utils';
import type { Props } from './types';

type SettingProps = {
  label: string;
  fallback: number;
  value: number | undefined;
  onChange: (text: string) => void;
};

/** One setting. Once left, it shows what was stored: a typed -3 reads 0, as explorers clamp it. */
export function Setting({ label, fallback, value, onChange }: SettingProps) {
  const [revision, setRevision] = useState(0);
  return (
    <TextField
      key={revision}
      type="number"
      min={0}
      step="any"
      leftLabel={label}
      placeholder={String(fallback)}
      value={value ?? ''}
      onChange={event => onChange(event.target.value)}
      onBlur={event => {
        const text = event.target.value.trim();
        if ((text ? Number(text) : undefined) !== value) setRevision(previous => previous + 1);
      }}
      autoSelect
    />
  );
}

export default withSdk<Props>(({ sdk, entity, initialOpen = true }) => {
  const { AvatarLocomotionSettings } = sdk.components;
  const hasComponent = useHasComponent(entity, AvatarLocomotionSettings);
  const [value, setValue] = useComponentValue<PBAvatarLocomotionSettings>(
    entity,
    AvatarLocomotionSettings,
  );

  const handleChange = useCallback(
    (key: LocomotionKey, text: string) => {
      const next = setLocomotionSetting(value ?? {}, key, text);
      if (next) setValue(next);
    },
    [value, setValue],
  );

  const handleRemove = useCallback(async () => {
    sdk.operations.removeComponent(entity, AvatarLocomotionSettings);
    await sdk.operations.dispatch();
    analytics.track(Event.REMOVE_COMPONENT, {
      componentName: CoreComponents.AVATAR_LOCOMOTION_SETTINGS,
    });
  }, [sdk, entity, AvatarLocomotionSettings]);

  if (!hasComponent) return null;

  return (
    <Container
      label="Locomotion Settings"
      className="AvatarLocomotionSettings"
      initialOpen={initialOpen}
      rightContent={
        <InfoTooltip
          text="Changes how fast the player moves and how high they jump while they are in this scene."
          link="https://docs.decentraland.org/creator/sdk7/interactivity/avatars/locomotion/"
          type="help"
        />
      }
      component={AvatarLocomotionSettings}
      entity={entity}
      onRemoveContainer={handleRemove}
    >
      {LOCOMOTION_GROUPS.map(group => (
        <Block
          key={group.label}
          label={`${group.label} (${group.unit})`}
        >
          {group.fields.map(field => (
            <Setting
              key={field.key}
              label={field.label}
              fallback={field.fallback}
              value={value?.[field.key]}
              onChange={text => handleChange(field.key, text)}
            />
          ))}
        </Block>
      ))}
      <PlayerComponentNote
        smartItem={{ name: 'Locomotion Settings', script: 'locomotion-settings.ts' }}
      >
        Empty fields keep the default, shown in grey. Values apply only while the player is inside
        this scene.
      </PlayerComponentNote>
    </Container>
  );
});
