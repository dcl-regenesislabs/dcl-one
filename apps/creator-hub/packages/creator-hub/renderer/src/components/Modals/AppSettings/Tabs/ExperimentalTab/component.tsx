import { useCallback, useState } from 'react';
import Button from '/@/atoms/Button';
import Text from '/@/atoms/Text';

import { env, misc } from '#preload';
import { Env } from '/shared/types/env';

import { t } from '/@/modules/store/translation/utils';
import { IS_NON_PRODUCTION_BUILD } from '/@/modules/buildMode';
import { ToggleRow } from '../../ToggleRow';
import type { BaseTabProps } from '../../types';

import './styles.css';

/**
 * The environment the app started with, read once: the dcl.dev setting applies only at startup.
 * An `--env` launch argument comes back on every restart, so while one is set a restart changes
 * nothing. In watch mode the Electron process exiting stops the dev server too, so a relaunch
 * finds nothing to load.
 */
const readRunningEnv = () => ({
  runningOnDclOne: env.getEnv() === Env.DCL_ONE,
  envFromArgument: env.isEnvFromArgument(),
  canRelaunch: !import.meta.env.DEV,
});

const ExperimentalTab = ({ settings, updateSettings }: BaseTabProps) => {
  const [{ runningOnDclOne, envFromArgument, canRelaunch }] = useState(readRunningEnv);
  const handleDevAssetCatalogChange = useCallback(
    (checked: boolean) => {
      updateSettings({ ...settings, useDevAssetCatalog: checked });
    },
    [settings, updateSettings],
  );

  const handleDclOneEnvChange = useCallback(
    (checked: boolean) => {
      updateSettings({ ...settings, useDclOneEnv: checked });
    },
    [settings, updateSettings],
  );

  const handleRestart = useCallback(() => {
    void misc.relaunch();
  }, []);

  const restartPending = !envFromArgument && !!settings.useDclOneEnv !== runningOnDclOne;

  return (
    <div className="FormContainer ExperimentalTab">
      <div className="ExperimentalField">
        <ToggleRow
          checked={!!settings.useDclOneEnv}
          label={t('modal.app_settings.fields.dcl_one_env.toggle')}
          onChange={handleDclOneEnvChange}
        />
        <Text
          variant="body2"
          tone="secondary"
          className="ExperimentalHint"
        >
          {t('modal.app_settings.fields.dcl_one_env.help')}
        </Text>
        {envFromArgument && (
          <Text
            variant="body2"
            tone="secondary"
            className="ExperimentalHint"
          >
            {t('modal.app_settings.fields.dcl_one_env.argument_in_use')}
          </Text>
        )}
        {restartPending && (
          <div className="ExperimentalHint ExperimentalRestart">
            <Text
              variant="body2"
              tone="secondary"
            >
              {t('modal.app_settings.fields.dcl_one_env.restart_pending')}
            </Text>
            {canRelaunch && (
              <Button
                variant="outline"
                size="sm"
                onClick={handleRestart}
              >
                {t('modal.app_settings.fields.dcl_one_env.restart')}
              </Button>
            )}
          </div>
        )}
      </div>
      {/* Dev/QA only: shown solely in non-production builds so unreleased smart items can be tested
          from the dev CDN. */}
      {IS_NON_PRODUCTION_BUILD && (
        <div className="ExperimentalField">
          <ToggleRow
            checked={!!settings.useDevAssetCatalog}
            label={t('modal.app_settings.fields.dev_asset_catalog.toggle')}
            onChange={handleDevAssetCatalogChange}
          />
          <Text
            variant="body2"
            tone="secondary"
            className="ExperimentalHint"
          >
            {t('modal.app_settings.fields.dev_asset_catalog.help')}
          </Text>
        </div>
      )}
    </div>
  );
};

export default ExperimentalTab;
