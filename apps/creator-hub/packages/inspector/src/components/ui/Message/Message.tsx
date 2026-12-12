import React, { useCallback } from 'react';
import { VscQuestion as QuestionIcon } from 'react-icons/vsc';
import { AiOutlineInfoCircle as InfoIcon } from 'react-icons/ai';
import { FiAlertTriangle as WarningIcon } from 'react-icons/fi';
import { cx } from '../../../lib/utils/cx';
import WarningErrorIcon from '../../Icons/Feedback';

import { type Props, MessageType } from './types';

import './Message.css';

const Message: React.FC<Props> = ({
  className,
  text,
  type = MessageType.INFO,
  icon = true,
  id,
}) => {
  if (!text || typeof text === 'boolean') {
    return null;
  }

  const renderIcon = useCallback(() => {
    switch (type) {
      case MessageType.ERROR:
        return (
          <WarningErrorIcon
            className="Icon"
            size={14}
          />
        );
      case MessageType.WARNING:
        return (
          <WarningIcon
            className="Icon"
            size={14}
          />
        );
      case MessageType.QUESTION:
        return (
          <QuestionIcon
            className="Icon"
            size={14}
          />
        );
      case MessageType.INFO:
      default:
        return (
          <InfoIcon
            className="Icon"
            size={14}
          />
        );
    }
  }, [type]);

  return (
    <p
      id={id}
      className={cx('Message', className, type)}
    >
      {icon && renderIcon()}
      <span>{text}</span>
    </p>
  );
};

export default React.memo(Message);
