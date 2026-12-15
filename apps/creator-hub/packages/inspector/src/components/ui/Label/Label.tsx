import React from 'react';
import { cx } from '../../../lib/utils/cx';
import { titleCaseNode } from '../../../lib/utils/title-case';

import { type Props } from './types';

import './Label.css';

const Label: React.FC<Props> = ({ text, className, header, htmlFor, keepCase }) => {
  return text ? (
    <label
      className={cx('Label', className, { Header: header })}
      htmlFor={htmlFor}
    >
      {keepCase ? text : titleCaseNode(text)}
    </label>
  ) : null;
};

export default React.memo(Label);
