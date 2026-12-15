import type { ReactNode } from 'react';
import IconButton from '/@/atoms/IconButton';
import Text from '/@/atoms/Text';
import { Tooltip } from '@dcl/one-ui';
import { LIGHT_REGULAR_TOOLTIP } from '/@/themes/tooltip';

import { InfoOutlinedIcon } from '/@/atoms/icons-material';

import './styles.css';

export type Metric = {
  label: string;
  /** Explains how the metric is computed. Shown on the label's info button. */
  tooltip: string;
  value: ReactNode;
  /** Set beside the value at regular weight, e.g. "min". */
  unit?: string;
  /** Palette path for the value, e.g. "success.main", or a CSS color. */
  color?: string;
};

const PALETTE_COLORS: Record<string, string> = {
  'success.main': 'var(--success)',
  'primary.main': 'var(--primary)',
};

/** A labelled figure: the label with its info tooltip, then the value. */
export function MetricDisplay({ label, tooltip, value, unit, color }: Metric) {
  return (
    <div className="MetricDisplay">
      <div className="MetricLabel">
        <Text
          variant="body2"
          className="Label"
        >
          {label}
        </Text>
        <Tooltip
          {...LIGHT_REGULAR_TOOLTIP}
          label={tooltip}
          side="top"
          portal
          keepInViewport
          snap
          maxWidth={300}
        >
          <IconButton
            className="MetricInfo"
            aria-label={tooltip}
          >
            <InfoOutlinedIcon />
          </IconButton>
        </Tooltip>
      </div>
      <Text
        variant="h4"
        as="p"
        className="MetricValue"
        style={{
          color: color ? (PALETTE_COLORS[color] ?? color) : 'var(--palette-neutral-softWhite)',
        }}
      >
        {value}
        {unit && <span className="MetricUnit"> {unit}</span>}
      </Text>
    </div>
  );
}
