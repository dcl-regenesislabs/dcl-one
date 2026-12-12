import type { CSSProperties, ReactNode } from 'react'
import styles from './Table.module.css'

export type TableColumn<Row> = {
  /** Unique among the table's columns. */
  id: string
  header: ReactNode
  cell: (row: Row) => ReactNode
  /** `start` (the default), `center` or `end`, for the header and every cell of the column. */
  align?: 'start' | 'center' | 'end'
  /** The column that names each row: its cells are `<th scope="row">`. At most one column sets it. */
  rowHeader?: boolean
}

type TableName = { label: string; labelledBy?: never } | { label?: never; labelledBy: string }

export type TableProps<Row> = TableName & {
  columns: readonly TableColumn<Row>[]
  rows: readonly Row[]
  rowKey: (row: Row) => string
  /** Shown in one cell across every column while `rows` is empty. */
  empty: ReactNode
  /**
   * Pressing a row with the pointer. Not reachable by keyboard: the row must also hold a focusable
   * control that does the same, such as an inline Button in its header cell.
   */
  onRowClick?: (row: Row) => void
  /** Below the scroller, inside the frame: a pager or a rows-per-page field. */
  footer?: ReactNode
  /** Under this width (px) the table scrolls sideways instead of squeezing its columns. */
  minWidth?: number
}

/** A dark rounded frame around a native table: an uppercase header row, striped rows and an empty row. */
export function Table<Row>({
  columns,
  rows,
  rowKey,
  empty,
  onRowClick,
  footer,
  minWidth,
  label,
  labelledBy
}: TableProps<Row>) {
  if (columns.filter((column) => column.rowHeader).length > 1) {
    throw new Error('Table accepts at most one rowHeader column')
  }
  return (
    <div className={styles.frame}>
      <div className={styles.scroller}>
        <table
          className={styles.table}
          aria-label={label}
          aria-labelledby={labelledBy}
          style={
            minWidth ? ({ '--dcl-table-min-width': `${minWidth}px` } as CSSProperties) : undefined
          }
        >
          <thead>
            <tr>
              {columns.map((column) => (
                <th key={column.id} scope="col" data-align={column.align ?? 'start'}>
                  {column.header}
                </th>
              ))}
            </tr>
          </thead>
          <tbody>
            {rows.map((row) => (
              <tr
                key={rowKey(row)}
                className={styles.row}
                data-clickable={onRowClick ? 'true' : undefined}
                onClick={onRowClick ? () => onRowClick(row) : undefined}
              >
                {columns.map((column) =>
                  column.rowHeader ? (
                    <th key={column.id} scope="row" data-align={column.align ?? 'start'}>
                      {column.cell(row)}
                    </th>
                  ) : (
                    <td key={column.id} data-align={column.align ?? 'start'}>
                      {column.cell(row)}
                    </td>
                  )
                )}
              </tr>
            ))}
            {rows.length === 0 ? (
              <tr>
                <td colSpan={columns.length} className={styles.empty}>
                  {empty}
                </td>
              </tr>
            ) : null}
          </tbody>
        </table>
      </div>
      {footer ? <div className={styles.footer}>{footer}</div> : null}
    </div>
  )
}
