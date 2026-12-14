import React, { useCallback } from 'react';
import { IoAlertCircleOutline as AlertIcon, IoCheckmark as CheckIcon } from 'react-icons/io5';
import { cx } from '../../../../lib/utils/cx';
import type { Props } from './types';
import './Option.css';

type ListOptionProps = Props & {
  id?: string;
  active?: boolean;
  onMouseEnter?: React.MouseEventHandler<HTMLDivElement>;
};

// Only a label cut off by its box gets a hover tooltip with its full text.
function showFullTextWhenCut(e: React.MouseEvent<HTMLElement>) {
  const el = e.currentTarget;
  el.title = el.scrollWidth > el.clientWidth ? (el.textContent ?? '') : '';
}
const Option: React.FC<ListOptionProps> = props => {
  const {
    id,
    active,
    onMouseEnter,
    className,
    description,
    disabled,
    error,
    header,
    label,
    leftIcon,
    leftContent,
    minWidth,
    rightIcon,
    secondaryText,
    selected,
    value,
    isField,
    onClick,
  } = props;

  const renderSelectedOption = useCallback(() => {
    return (
      isField && (
        <div className="SelectedContent">
          {selected && (
            <CheckIcon
              className="SelectedIcon"
              size={16}
            />
          )}
        </div>
      )
    );
  }, [selected, isField]);

  const renderLeftContent = useCallback(() => {
    if (leftIcon) {
      return (
        <div className="LeftContent">
          <span className="LeftIcon">{leftIcon}</span>
        </div>
      );
    } else if (leftContent) {
      return <div className="LeftContent">{leftContent}</div>;
    }
  }, [leftIcon, leftContent]);

  const renderRightContent = useCallback(() => {
    if (error) {
      return (
        <div className="RightContent">
          <span className="RightIcon">
            <AlertIcon />
          </span>
        </div>
      );
    } else if (secondaryText) {
      return (
        <div className="RightContent">
          {<label className="SecondaryText">{secondaryText}</label>}
        </div>
      );
    } else if (rightIcon) {
      return (
        <div className="RightContent">
          <span className="RightIcon">{rightIcon}</span>
        </div>
      );
    }
  }, [secondaryText, rightIcon, error]);

  const renderDescription = useCallback(() => {
    if (description) {
      return <div className="Description">{description}</div>;
    }
  }, [description]);

  const handleOnClick = useCallback(
    (e: React.MouseEvent<HTMLDivElement, MouseEvent>, value: Props) => {
      onClick && onClick(e, value);
    },
    [onClick],
  );

  return (
    <div
      className={cx('OptionContainer', className, {
        disabled: !!disabled,
        error: !!error,
        header: !!header,
        selected: !!selected,
        active: !!active,
      })}
      onClick={e => handleOnClick(e, props)}
      onMouseEnter={onMouseEnter}
      {...(id && !header
        ? {
            id,
            role: 'option',
            'aria-selected': !!selected,
            'aria-disabled': disabled || undefined,
          }
        : {})}
    >
      {header ? (
        <div className="OptionHeader">{header}</div>
      ) : (
        <>
          <div className="OptionContent">
            {renderSelectedOption()}
            {renderLeftContent()}
            <span
              className={cx('Option', { Disabled: disabled })}
              style={{ minWidth: minWidth }}
              onMouseEnter={showFullTextWhenCut}
            >
              {label ?? value}
            </span>
            {renderRightContent()}
          </div>
          {renderDescription()}
        </>
      )}
    </div>
  );
};

export default React.memo(Option);
