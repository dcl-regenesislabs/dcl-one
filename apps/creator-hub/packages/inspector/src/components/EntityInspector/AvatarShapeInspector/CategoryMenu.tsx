import { useCallback, useRef, useState } from 'react';
import { createPortal } from 'react-dom';

import type { WearableCategory, WearableCategoryInfo } from '../../../lib/logic/wearables';
import { usePopoverPosition } from '../../ui/usePopoverPosition';
import { CategoryIcon } from './CategoryIcon';
import { Add } from './designIcons';

import styles from './AvatarShapeInspector.module.css';

type Props = {
  /** The group, for the button's name: "Add a head slot". */
  groupLabel: string;
  categories: readonly WearableCategoryInfo[];
  onAdd: (category: WearableCategory) => void;
};

/** The + of a group of slots: a menu of the group's slots that have no row yet. */
export function CategoryMenu({ groupLabel, categories, onAdd }: Props) {
  const [open, setOpen] = useState(false);
  const anchorRef = useRef<HTMLButtonElement>(null);
  const menuRef = useRef<HTMLUListElement>(null);
  const close = useCallback(() => setOpen(false), []);
  const position = usePopoverPosition({
    anchorRef,
    popoverRef: menuRef,
    open,
    onDismiss: close,
    align: 'right',
  });

  if (!categories.length) return null;
  return (
    <>
      <button
        ref={anchorRef}
        type="button"
        className={styles.addButton}
        aria-label={`Add a ${groupLabel.toLowerCase()} slot`}
        title={`Add a ${groupLabel.toLowerCase()} slot`}
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={() => setOpen(o => !o)}
      >
        <Add />
      </button>
      {open &&
        createPortal(
          <ul
            ref={menuRef}
            className={styles.menu}
            role="menu"
            aria-label={`${groupLabel} slots`}
            style={{ top: position.top, left: position.left }}
            onKeyDown={event => event.key === 'Escape' && close()}
          >
            {categories.map(category => (
              <li
                key={category.id}
                role="none"
              >
                <button
                  type="button"
                  role="menuitem"
                  className={styles.menuItem}
                  onClick={() => {
                    close();
                    onAdd(category.id);
                  }}
                >
                  <CategoryIcon
                    category={category.id}
                    className={styles.menuIcon}
                  />
                  {category.label}
                </button>
              </li>
            ))}
          </ul>,
          document.body,
        )}
    </>
  );
}
