import React from 'react';
import { GeneralCloseThick } from '@dcl/one-ui';
import { cx } from '../../../lib/utils/cx';

import type { Props } from './types';

import './Pill.css';

const Pill: React.FC<Props> = ({ className, content, removeLabel, onRemove }) => {
  return (
    <div className={cx('Pill', className)}>
      <div
        className="Content"
        title={typeof content === 'string' ? content : undefined}
      >
        {content}
      </div>
      <button
        type="button"
        className="RemoveButton"
        aria-label={removeLabel}
        onClick={onRemove}
      >
        <GeneralCloseThick aria-hidden="true" />
      </button>
    </div>
  );
};

export default React.memo(Pill);
