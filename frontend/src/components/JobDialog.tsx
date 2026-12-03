import { useSearchParams } from 'react-router-dom'
import { LogIn, Square } from 'lucide-react'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { Button } from '@/components/ui/button'
import { JobPanel } from './JobPanel'
import { useCancelJobMutation, useJob, useMarkJobReadMutation } from '@/api/jobs'
import { useKiteStatus } from '@/api/kite'
import { useOpenKiteLogin } from '@/hooks/useOpenKiteLogin'
import { JOB_LABELS, KITE_JOB_KINDS, isJobActive } from '@/lib/jobs'
import { notify } from '@/lib/notify'
import type { JobDetail, KitePriceHistoryResult, MfNavHistoryResult } from '@/types/jobs'

function failedLines(job: JobDetail): string[] {
  if (job.kind === 'mf_nav_history') return (job.result as MfNavHistoryResult | null)?.failed ?? []
  if (job.kind === 'kite_price_history') return (job.result as KitePriceHistoryResult | null)?.result.failed ?? []
  return []
}

function mismatchLines(job: JobDetail): string[] {
  if (job.kind !== 'kite_price_history') return []
  return (job.result as KitePriceHistoryResult | null)?.result.price_mismatches ?? []
}

function WarningLines({ title, lines }: { title: string; lines: string[] }) {
  if (!lines.length) return null
  return (
    <div className="space-y-0.5">
      <p className="text-xs font-semibold text-warning">{title}</p>
      {lines.map((line) => (
        <p key={line} className="text-xs text-warning">• {line}</p>
      ))}
    </div>
  )
}

function JobResult({ job }: { job: JobDetail }) {
  const failed = failedLines(job)
  const mismatches = mismatchLines(job)
  if (!failed.length && !mismatches.length) return null
  return (
    <div className="space-y-2">
      <WarningLines title={`${failed.length} failed`} lines={failed} />
      <WarningLines
        title={`${mismatches.length} price mismatch${mismatches.length > 1 ? 'es' : ''}`}
        lines={mismatches}
      />
    </div>
  )
}

function KiteJobActions({ job }: { job: JobDetail }) {
  const { data: kite } = useKiteStatus()
  const cancel = useCancelJobMutation()
  const openKiteLogin = useOpenKiteLogin()
  const waiting = job.status === 'waiting_login'
  const loginUrl = kite?.login_url
  const active = isJobActive(job)
  return (
    <DialogFooter>
      {waiting && loginUrl && (
        <Button size="sm" onClick={() => openKiteLogin(loginUrl)}>
          <LogIn className="size-3.5" />
          Login with Kite
        </Button>
      )}
      <Button
        size="sm"
        variant="destructive"
        disabled={!active || cancel.isPending}
        onClick={() => cancel.mutate(job.id, { onError: (e) => notify.error(String(e)) })}
      >
        <Square className="size-3 fill-current" />
        {waiting ? 'Cancel' : 'Halt'}
      </Button>
    </DialogFooter>
  )
}

export function JobDialog() {
  const [searchParams, setSearchParams] = useSearchParams()
  const raw = searchParams.get('job')
  const jobId = raw ? Number(raw) : null
  const { data: job, isError } = useJob(jobId)
  const markRead = useMarkJobReadMutation()

  if (jobId == null) return null

  function close() {
    if (job && !isJobActive(job) && !job.read_at) markRead.mutate(job.id)
    const next = new URLSearchParams(searchParams)
    next.delete('job')
    setSearchParams(next)
  }

  return (
    <Dialog open onOpenChange={(open) => !open && close()}>
      <DialogContent className="sm:max-w-xl">
        <DialogHeader>
          <DialogTitle>{job ? JOB_LABELS[job.kind] : 'Background job'}</DialogTitle>
          <DialogDescription className="truncate" title={job?.summary ?? undefined}>
            {job?.summary ?? '\u00a0'}
          </DialogDescription>
        </DialogHeader>
        {isError && <p className="text-xs text-muted-foreground">This job no longer exists.</p>}
        {job && (
          <JobPanel job={job}>
            <JobResult job={job} />
          </JobPanel>
        )}
        {job && KITE_JOB_KINDS.includes(job.kind) && <KiteJobActions job={job} />}
      </DialogContent>
    </Dialog>
  )
}
