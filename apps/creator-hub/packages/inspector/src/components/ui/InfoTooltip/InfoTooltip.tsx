import React, { useCallback, useState } from 'react';
import { GeneralInfoButton } from '@dcl/one-ui';
import { FiAlertTriangle as WarningIcon } from 'react-icons/fi';
import { cx } from '../../../lib/utils/cx';
import { Tooltip } from '../Tooltip';

import type { Position, Props } from './types';

import './InfoTooltip.css';

type Side = 'top' | 'bottom' | 'left' | 'right';

const MAX_WIDTH = 250;
const GAP = 8;

const getSide = (position: Position): Side => position.split(' ')[0] as Side;

const InfoTooltip: React.FC<Props> = ({
  className,
  arrow = false,
  text,
  link,
  trigger,
  label,
  type = 'info',
  position = 'right center',
  open,
  disabled = false,
  hoverable = true,
  hideOnScroll = true,
  openOnTriggerMouseEnter = true,
  closeOnTriggerClick = false,
  onOpen,
  onClose,
}) => {
  const [anchor, setAnchor] = useState<HTMLSpanElement | null>(null);
  const [isHovered, setIsHovered] = useState(false);
  const [isClosedByClick, setIsClosedByClick] = useState(false);

  const handleOpenChange = useCallback(
    (isOpen: boolean) => {
      setIsHovered(isOpen);
      if (isOpen) {
        onOpen && onOpen();
      } else {
        setIsClosedByClick(false);
        onClose && onClose();
      }
    },
    [onOpen, onClose],
  );

  const handleTriggerClick = useCallback(
    (event: React.MouseEvent) => {
      if (!trigger) event.preventDefault();
      if (closeOnTriggerClick && isHovered) setIsClosedByClick(true);
    },
    [trigger, closeOnTriggerClick, isHovered],
  );

  const renderIconTrigger = useCallback(() => {
    // The design draws info and help with the same info button.
    return type === 'warning' ? <WarningIcon size={16} /> : <GeneralInfoButton size={12} />;
  }, [type]);

  const renderContent = useCallback(() => {
    return (
      <>
        {text}{' '}
        {link ? (
          <a
            href={link}
            target="_blank"
          >
            Learn more
          </a>
        ) : null}
      </>
    );
  }, [text, link]);

  return (
    <>
      {/* The icon trigger takes keyboard focus, which opens the tip as hover does. A custom
          trigger brings its own control. */}
      <span
        ref={setAnchor}
        className={cx('InfoTooltipTrigger', { hovered: isHovered })}
        onClick={handleTriggerClick}
        {...(trigger
          ? {}
          : {
              role: 'button',
              tabIndex: 0,
              'aria-label': label ?? (type === 'warning' ? 'Warning' : 'More information'),
            })}
      >
        {trigger ?? renderIconTrigger()}
      </span>
      <Tooltip
        anchor={anchor}
        content={renderContent()}
        tipClassName={cx('InfoTooltip', className)}
        side={getSide(position)}
        open={open}
        onOpenChange={handleOpenChange}
        disabled={disabled || !openOnTriggerMouseEnter || isClosedByClick}
        interactive={hoverable}
        closeOnScroll={hideOnScroll}
        maxWidth={MAX_WIDTH}
        gap={GAP}
        keepInViewport
        arrow={arrow}
      />
    </>
  );
};

export default React.memo(InfoTooltip);
