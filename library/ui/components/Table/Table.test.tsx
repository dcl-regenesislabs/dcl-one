import '@testing-library/jest-dom/vitest'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fireEvent, render, screen, within } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import { Table, type TableColumn } from './Table'

type Person = { id: string; name: string; sales: number }

const people: Person[] = [
  { id: 'a', name: 'Ada', sales: 3 },
  { id: 'b', name: 'Bo', sales: 7 }
]

const columns: TableColumn<Person>[] = [
  { id: 'name', header: 'Name', cell: (row) => row.name, rowHeader: true },
  { id: 'sales', header: 'Sales', cell: (row) => row.sales, align: 'end' }
]

describe('Table', () => {
  describe('when it has rows', () => {
    it('should name the table and give each column a column header', () => {
      render(<Table label="Sellers" columns={columns} rows={people} rowKey={(row) => row.id} empty="None" />)
      const table = screen.getByRole('table', { name: 'Sellers' })
      const headers = within(table).getAllByRole('columnheader')
      expect(headers.map((header) => header.textContent)).toEqual(['Name', 'Sales'])
      headers.forEach((header) => expect(header).toHaveAttribute('scope', 'col'))
    })

    it('should draw the row header column as a row header and the others as cells', () => {
      render(<Table label="Sellers" columns={columns} rows={people} rowKey={(row) => row.id} empty="None" />)
      const rowHeaders = screen.getAllByRole('rowheader')
      expect(rowHeaders.map((cell) => cell.textContent)).toEqual(['Ada', 'Bo'])
      rowHeaders.forEach((cell) => expect(cell).toHaveAttribute('scope', 'row'))
      expect(screen.getAllByRole('cell').map((cell) => cell.textContent)).toEqual(['3', '7'])
    })

    it('should not show the empty content', () => {
      render(<Table label="Sellers" columns={columns} rows={people} rowKey={(row) => row.id} empty="None" />)
      expect(screen.queryByText('None')).not.toBeInTheDocument()
    })

    it('should mark each cell with its column alignment', () => {
      render(<Table label="Sellers" columns={columns} rows={people} rowKey={(row) => row.id} empty="None" />)
      expect(screen.getByRole('columnheader', { name: 'Sales' })).toHaveAttribute('data-align', 'end')
      expect(screen.getByRole('cell', { name: '3' })).toHaveAttribute('data-align', 'end')
      expect(screen.getByRole('rowheader', { name: 'Ada' })).toHaveAttribute('data-align', 'start')
    })

    it('should take its name from another element when labelled by it', () => {
      render(
        <>
          <h2 id="sellers-title">Top sellers</h2>
          <Table labelledBy="sellers-title" columns={columns} rows={people} rowKey={(row) => row.id} empty="None" />
        </>
      )
      expect(screen.getByRole('table', { name: 'Top sellers' })).toBeInTheDocument()
    })
  })

  describe('when it has no rows', () => {
    it('should show the empty content in one cell across every column', () => {
      render(<Table label="Sellers" columns={columns} rows={[]} rowKey={(row) => row.id} empty="No sellers yet" />)
      const cell = screen.getByRole('cell', { name: 'No sellers yet' })
      expect(cell).toHaveAttribute('colspan', '2')
      expect(screen.queryAllByRole('rowheader')).toHaveLength(0)
    })

    it('should keep the column headers', () => {
      render(<Table label="Sellers" columns={columns} rows={[]} rowKey={(row) => row.id} empty="No sellers yet" />)
      expect(screen.getAllByRole('columnheader')).toHaveLength(2)
    })
  })

  describe('when a row is pressed', () => {
    it('should call onRowClick with that row', () => {
      const onRowClick = vi.fn()
      render(
        <Table label="Sellers" columns={columns} rows={people} rowKey={(row) => row.id} empty="None" onRowClick={onRowClick} />
      )
      fireEvent.click(screen.getByRole('cell', { name: '7' }))
      expect(onRowClick).toHaveBeenCalledWith(people[1])
    })

    it('should mark rows as clickable only when onRowClick is given', () => {
      const { rerender } = render(
        <Table label="Sellers" columns={columns} rows={people} rowKey={(row) => row.id} empty="None" />
      )
      expect(screen.getByRole('rowheader', { name: 'Ada' }).closest('tr')).not.toHaveAttribute('data-clickable')
      rerender(
        <Table label="Sellers" columns={columns} rows={people} rowKey={(row) => row.id} empty="None" onRowClick={() => {}} />
      )
      expect(screen.getByRole('rowheader', { name: 'Ada' }).closest('tr')).toHaveAttribute('data-clickable', 'true')
    })
  })

  describe('when it has a footer and a minimum width', () => {
    it('should show the footer and expose the given width to the stylesheet', () => {
      render(
        <Table
          label="Sellers"
          columns={columns}
          rows={people}
          rowKey={(row) => row.id}
          empty="None"
          minWidth={720}
          footer={<span>Page 1</span>}
        />
      )
      expect(screen.getByText('Page 1')).toBeInTheDocument()
      const table = screen.getByRole('table')
      expect(table.style.getPropertyValue('--dcl-table-min-width')).toBe('720px')
      expect(table.style.minWidth).toBe('')
    })

    it('should render no footer when none is given', () => {
      const { container } = render(
        <Table label="Sellers" columns={columns} rows={people} rowKey={(row) => row.id} empty="None" />
      )
      expect(container.firstElementChild?.children).toHaveLength(1)
    })
  })

  describe('when two columns claim the row header', () => {
    it('should throw', () => {
      vi.spyOn(console, 'error').mockImplementation(() => {})
      const twoHeaders = columns.map((column) => ({ ...column, rowHeader: true }))
      expect(() =>
        render(<Table label="Sellers" columns={twoHeaders} rows={people} rowKey={(row) => row.id} empty="None" />)
      ).toThrow('Table accepts at most one rowHeader column')
    })
  })

  describe('when its stylesheet is read', () => {
    const css = readFileSync(join(process.cwd(), 'components/Table/Table.module.css'), 'utf8')
    const reduced = css.slice(css.indexOf('@media (prefers-reduced-motion: reduce)'))

    it('should fade a row background between states', () => {
      expect(css).toMatch(/\.row \{\s*transition: background-color 100ms ease-out;/)
    })

    it('should turn the fade off under reduced motion', () => {
      expect(reduced).toMatch(/\.row \{\s*transition: none;/)
    })
  })
})
