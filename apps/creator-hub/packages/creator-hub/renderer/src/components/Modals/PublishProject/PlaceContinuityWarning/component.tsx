import Alert from '/@/atoms/Alert';

import { t } from '/@/modules/store/translation/utils';

import './styles.css';

const CONSEQUENCES = ['engagement', 'analytics'] as const;

type Props = (
  | { kind: 'land' }
  | {
      kind: 'world-merge';
      /** Number of existing world scenes the new deployment overlaps (two or more). */
      overlap: number;
    }
  | { kind: 'world-replace' }
) & {
  /** The scene turns `authoritativeMultiplayer` on, so it can keep data in Multiplayer Server storage. */
  storage?: boolean;
};

const KEY = 'modal.publish_project.place_continuity';

function description(props: Props) {
  switch (props.kind) {
    case 'land':
      return t(`${KEY}.land_description`);
    case 'world-merge':
      return t(`${KEY}.world_merge_description`, { overlap: props.overlap });
    case 'world-replace':
      return t(`${KEY}.world_replace_description`);
  }
}

const TIP = {
  land: `${KEY}.tip`,
  'world-merge': `${KEY}.world_tip`,
  'world-replace': `${KEY}.world_replace_tip`,
} as const satisfies Record<Props['kind'], string>;

/**
 * Warns that a deployment will be registered as a new place (its place_id changes), so the
 * scene's current listing in the Places directory and everything attached to it stay behind.
 */
export function PlaceContinuityWarning(props: Props) {
  return (
    <Alert
      severity="warning"
      className="PlaceContinuityWarning"
      data-testid="place-continuity-warning"
      title={t('modal.publish_project.place_continuity.title')}
    >
      <p>{description(props)}</p>
      <p className="PlaceContinuityWarning-subtitle">
        {t('modal.publish_project.place_continuity.consequences_title')}
      </p>
      <ul className="PlaceContinuityWarning-list">
        {(props.storage ? [...CONSEQUENCES, 'storage' as const] : CONSEQUENCES).map(key => (
          <li key={key}>{t(`modal.publish_project.place_continuity.consequences.${key}`)}</li>
        ))}
      </ul>
      <p className="PlaceContinuityWarning-tip">{t(TIP[props.kind])}</p>
    </Alert>
  );
}
