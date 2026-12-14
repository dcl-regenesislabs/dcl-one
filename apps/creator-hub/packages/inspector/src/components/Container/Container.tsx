import React, { useCallback, useMemo, useState } from 'react';
import { FiAlertTriangle as WarningIcon } from 'react-icons/fi';
import { GeneralCopy, GeneralDelete, GeneralPaste, GeneralReset } from '@dcl/one-ui';
import { cx } from '../../lib/utils/cx';
import { titleCaseNode } from '../../lib/utils/title-case';
import { Button } from '../Button';
import { InfoTooltip } from '../ui/InfoTooltip';
import { ArrowDownIcon } from '../Icons/Design';
import MoreOptionsMenu from '../EntityInspector/MoreOptionsMenu';
import { useComponentClipboard } from '../../hooks/sdk/useComponentClipboard';

/**
 * ContainerContent is a wrapper component that allows returning both main content
 * and right content from within a field renderer, while ensuring they become
 * direct children of the Container.
 */
export const ContainerContent: React.FC<{
  content: React.ReactNode;
  rightContent?: React.ReactNode;
}> = _ => {
  return null;
};

import { type Props } from './types';

import './Container.css';

const Container: React.FC<React.PropsWithChildren<Props>> = props => {
  const [open, setOpen] = useState<boolean>(props.initialOpen ?? true);
  const Icon = <ArrowDownIcon className={cx('icon', { collapsed: !open })} />;

  const { children, rightContentFromChildren } = useMemo(() => {
    const childrenArray = React.Children.toArray(props.children);

    // Find ContainerContent
    const containerContentIndex = childrenArray.findIndex(
      child => React.isValidElement(child) && child.type === ContainerContent,
    );

    // Handle ContainerContent (it can provide both content and right content)
    if (containerContentIndex !== -1) {
      const containerContent = childrenArray[containerContentIndex];
      const otherChildren = childrenArray.filter((_, index) => index !== containerContentIndex);

      if (React.isValidElement(containerContent)) {
        const { content, rightContent } = containerContent.props;
        return {
          children: [...otherChildren, content],
          rightContentFromChildren: rightContent || null,
        };
      }
    }

    return {
      children: childrenArray,
      rightContentFromChildren: null,
    };
  }, [props.children]);

  const renderIndicator = useCallback(() => {
    if (props.indicator) {
      return (
        <span className="indicator">
          {typeof props.indicator === 'boolean' ? (
            <WarningIcon />
          ) : typeof props.indicator === 'string' ? (
            <InfoTooltip
              text={props.indicator}
              type="warning"
              position="top center"
            />
          ) : (
            props.indicator
          )}
        </span>
      );
    }

    return null;
  }, [props.indicator]);

  const finalRightContent = rightContentFromChildren || props.rightContent;

  const {
    onCopyValues,
    onPasteValues,
    onResetValues,
    enabled: clipboardEnabled,
    canReset,
  } = useComponentClipboard(props.entity, props.component);

  const hasMenu = !!props.onRemoveContainer || clipboardEnabled;

  const shouldRenderRightContent = useMemo(() => {
    return finalRightContent || hasMenu;
  }, [finalRightContent, hasMenu]);

  const renderRightContent = useCallback(() => {
    return (
      <div className="RightContent">
        {finalRightContent}
        {hasMenu && (
          <MoreOptionsMenu className="ContainerMenu">
            {clipboardEnabled ? (
              <Button
                variant="secondary"
                size="sm"
                onClick={onCopyValues}
              >
                <GeneralCopy
                  size="1em"
                  aria-hidden
                />{' '}
                Copy Values
              </Button>
            ) : null}
            {clipboardEnabled ? (
              <Button
                variant="secondary"
                size="sm"
                onClick={onPasteValues}
              >
                <GeneralPaste
                  size="1em"
                  aria-hidden
                />{' '}
                Paste Values
              </Button>
            ) : null}
            {canReset ? (
              <Button
                variant="secondary"
                size="sm"
                onClick={onResetValues}
              >
                <GeneralReset
                  size="1em"
                  aria-hidden
                />{' '}
                Reset Values
              </Button>
            ) : null}
            {props.onRemoveContainer ? (
              <Button
                variant="secondary"
                size="sm"
                className="RemoveButton"
                onClick={props.onRemoveContainer}
              >
                <GeneralDelete
                  size="1em"
                  aria-hidden
                />{' '}
                Delete Component
              </Button>
            ) : null}
          </MoreOptionsMenu>
        )}
      </div>
    );
  }, [
    finalRightContent,
    hasMenu,
    clipboardEnabled,
    onCopyValues,
    onPasteValues,
    canReset,
    onResetValues,
    props.onRemoveContainer,
  ]);

  return (
    <div
      className={cx('Container', props.className, props.variant, {
        open,
        border: props.border,
        'with-gap': props.gap,
      })}
    >
      {props.label && (
        <div
          className="title"
          onClick={() => {
            const next = !open;
            setOpen(next);
            props.onToggle?.(next);
          }}
        >
          {Icon}
          <span>{props.keepCase ? props.label : titleCaseNode(props.label)}</span>
          {renderIndicator()}
          {shouldRenderRightContent && renderRightContent()}
        </div>
      )}
      {open && <div className="content">{children}</div>}
    </div>
  );
};

export default React.memo(Container);
