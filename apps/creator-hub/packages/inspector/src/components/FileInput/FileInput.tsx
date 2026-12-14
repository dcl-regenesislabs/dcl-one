import React, { useImperativeHandle, useCallback, useEffect, useRef } from 'react';
import { useDrop } from 'react-dnd';
import { NativeTypes } from 'react-dnd-html5-backend';
import type { PropTypes } from './types';

function parseAccept(accept: PropTypes['accept']) {
  let value = '';
  for (const [key, values] of Object.entries(accept ?? {})) {
    value += `${key},${values.join(',')},`;
  }
  return value || '*';
}

export interface InputRef {
  onClick: () => void;
}

export const FileInput = React.forwardRef<InputRef, React.PropsWithChildren<PropTypes>>(
  (props, parentRef) => {
    const { disabled, onDrop, dropTarget = 'children' } = props;
    const acceptExtensions = Object.values(props.accept ?? []).flat();
    const inputRef = useRef<HTMLInputElement>(null);

    const [{ isHover }, drop] = useDrop(
      () => ({
        accept: [NativeTypes.FILE],
        drop(item: { files: File[] }, monitor) {
          // A nested file target (an asset field) already took the files.
          if (monitor.didDrop()) return;
          if (onDrop) onDrop(item.files);
        },
        canDrop(item: { files: File[] }) {
          if (disabled || acceptExtensions.length === 0) return !disabled;
          return item.files.every(file => !!acceptExtensions.find(ext => file.name.endsWith(ext)));
        },
        // Document-wide, the target counts as hovered only when no nested file target (an
        // asset field) is under the pointer, so that field can show it takes the files.
        collect: monitor => ({
          isHover: monitor.canDrop() && monitor.isOver({ shallow: dropTarget === 'document' }),
        }),
      }),
      [props],
    );

    // A document-wide target registers the root element, so every part of the page (canvas,
    // hierarchy, inspector, any assets tab) accepts the files. It only accepts native file
    // drags, so react-dnd drags between the page's own targets are unaffected.
    useEffect(() => {
      if (dropTarget !== 'document') return;
      drop(document.documentElement);
      return () => {
        drop(null);
      };
    }, [drop, dropTarget]);

    const handleClick = useCallback(() => {
      inputRef?.current?.click();
    }, [inputRef]);

    const handleFileSelected = useCallback(
      (e: React.ChangeEvent<HTMLInputElement>): void => {
        const files = Array.from(e.target.files ?? []);
        onDrop && onDrop(files);
        // Reset the input value so the same file can be selected again
        e.target.value = '';
      },
      [onDrop],
    );

    useEffect(() => {
      props.onHover?.(isHover);
      return () => props.onHover?.(false);
    }, [isHover]);

    useImperativeHandle(
      parentRef,
      () => ({
        onClick: handleClick,
      }),
      [handleClick],
    );

    return (
      <div ref={dropTarget === 'children' ? drop : undefined}>
        <input
          disabled={disabled}
          ref={inputRef}
          accept={parseAccept(props.accept)}
          type="file"
          tabIndex={-1}
          style={{ display: 'none' }}
          onChange={handleFileSelected}
          multiple={!!props.multiple}
        />
        {props.children}
      </div>
    );
  },
);

export default FileInput;
