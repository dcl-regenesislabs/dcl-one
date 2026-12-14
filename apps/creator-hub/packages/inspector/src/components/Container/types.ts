import type { Entity } from '@dcl/ecs';
import type { Component } from '../../lib/sdk/components';

export type Props = {
  label?: string;
  /** Show the label as written, for a name the user chose (a script file, a spawn area). */
  keepCase?: boolean;
  className?: string;
  rightContent?: JSX.Element;
  initialOpen?: boolean;
  indicator?: boolean | string | JSX.Element;
  border?: boolean;
  gap?: boolean;
  variant?: 'minimal';
  onToggle?: (open: boolean) => void;
  onRemoveContainer?: () => void;
  component?: Component<any>;
  entity?: Entity | Entity[];
};
