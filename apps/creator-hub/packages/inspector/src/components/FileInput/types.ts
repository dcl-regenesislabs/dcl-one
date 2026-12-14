export interface PropTypes {
  onDrop(files: File[]): void;
  onHover?(isHover: boolean): void;
  accept?: Record<string, string[]>;
  disabled?: boolean;
  multiple?: boolean;
  /**
   * Where files can be dropped: on the wrapped children (default) or anywhere in the
   * document, so a drop lands even over the canvas or a panel that is not the wrapper.
   */
  dropTarget?: 'children' | 'document';
}
