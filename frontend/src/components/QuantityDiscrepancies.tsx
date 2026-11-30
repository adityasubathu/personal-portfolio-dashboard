import { DataTable } from '@/components/DataTable'
import type { Column } from '@/components/DataTable'
import { Section } from '@/components/Section'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { shortDate } from '@/lib/format'
import { cn } from '@/lib/utils'
import type { QuantityDiscrepancy } from '@/types/trades'

interface QuantityDiscrepanciesProps {
  rows: QuantityDiscrepancy[] | undefined
  isLoading: boolean
  error: unknown
  onFix: (row: QuantityDiscrepancy) => void
  className?: string
}

export function QuantityDiscrepancies({ rows, isLoading, error, onFix, className }: QuantityDiscrepanciesProps) {
  const columns: Column<QuantityDiscrepancy>[] = [
    { key: 'tradingsymbol', label: 'Symbol', render: (d) => <span className="font-medium">{d.tradingsymbol}</span> },
    { key: 'isin', label: 'ISIN', render: (d) => <span className="text-muted-foreground">{d.isin ?? '—'}</span> },
    { key: 'instrument_type', label: 'Type', render: (d) => <Badge variant="outline">{d.instrument_type}</Badge> },
    { key: 'total_buy', label: 'Bought', align: 'right', render: (d) => <span data-numeric>{d.total_buy}</span> },
    { key: 'total_sell', label: 'Sold', align: 'right', render: (d) => <span data-numeric>{d.total_sell}</span> },
    {
      key: 'unmatched_sell',
      label: 'Uncovered',
      align: 'right',
      render: (d) => <span data-numeric className="font-medium text-negative">{d.unmatched_sell}</span>,
    },
    {
      key: 'first_unmatched_sell_date',
      label: 'First uncovered sell',
      render: (d) => shortDate(d.first_unmatched_sell_date),
    },
    {
      key: 'fix',
      label: '',
      align: 'right',
      render: (d) => (
        <Button size="xs" variant="outline" onClick={() => onFix(d)}>
          Fix
        </Button>
      ),
    },
  ]

  return (
    <Section
      className={cn(className)}
      bodyClassName={rows?.length ? 'p-0' : undefined}
      title={
        <span className="flex items-center gap-2">
          Quantity discrepancies
          {rows && rows.length > 0 && <Badge variant="destructive">{rows.length}</Badge>}
        </span>
      }
      description="Stocks and ETFs sold without enough earlier buys — usually a missing bonus or split credit."
    >
      {isLoading ? (
        <p className="text-xs text-muted-foreground">Checking…</p>
      ) : error ? (
        <p className="text-xs text-negative">Could not load discrepancies: {String(error)}</p>
      ) : (
        <DataTable
          columns={columns}
          rows={rows ?? []}
          rowKey={(d) => d.instrument_id}
          emptyMessage="No discrepancies — every sell is covered by earlier buys."
        />
      )}
    </Section>
  )
}
