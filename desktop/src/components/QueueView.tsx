import { useState } from 'react';
import type { ActionParams, Counts, Job } from '../../../packages/protocol/generated/client';
import {
  JOB_STATUS_LABELS,
  formatBytes,
  formatEta,
  formatSpeed,
  formatTimestamp,
  localInputToUtcIso,
  resumeModeLabel,
  utcIsoToLocalInput,
} from './format';
import {
  IconClock,
  IconExternalLink,
  IconFilm,
  IconFolder,
  IconPause,
  IconPlay,
  IconRotateCw,
  IconX,
} from './Icons';

type QueueFilter = 'unfinished' | 'active' | 'paused' | 'scheduled' | 'all';

interface Props {
  jobs: Job[];
  counts?: Counts;
  hasMoreActive: boolean;
  hasMoreAll: boolean;
  busy: boolean;
  connected: boolean;
  hasPendingRequest: boolean;
  onAction: (job: Job, action: ActionParams['action'], extra?: { priority?: number; scheduled_at?: string | null }) => Promise<void>;
  onLoadMore: (scope: 'active' | 'all') => Promise<void>;
  onReveal: (jobId: string) => Promise<void>;
  onOpen: (jobId: string) => Promise<void>;
  onOpenHistory?: () => void;
}

const ACTIVE_STATUSES = new Set(['queued', 'probing', 'downloading', 'postprocessing', 'pausing', 'retry_wait', 'waiting_children', 'waiting_for_children']);

function statusTone(status: string): string {
  if (status === 'complete') return 'tone-success';
  if (status === 'downloading' || status === 'probing' || status === 'postprocessing') return 'tone-accent';
  if (status === 'paused' || status === 'pausing' || status === 'waiting_for_auth' || status === 'scheduled' || status === 'retry_wait') return 'tone-warning';
  if (status === 'failed' || status === 'cancelled') return 'tone-error';
  return 'tone-muted';
}

export function QueueView({
  jobs,
  counts,
  hasMoreActive,
  hasMoreAll,
  busy,
  connected,
  hasPendingRequest,
  onAction,
  onLoadMore,
  onReveal,
  onOpen,
  onOpenHistory,
}: Props) {
  const [filter, setFilter] = useState<QueueFilter>('unfinished');
  const [editingScheduleId, setEditingScheduleId] = useState<string | null>(null);
  const [scheduleDraft, setScheduleDraft] = useState('');

  const visibleJobs = jobs.filter(job => {
    if (filter === 'all') return true;
    if (filter === 'paused') return job.status === 'paused' || job.status === 'pausing';
    if (filter === 'scheduled') return job.status === 'scheduled';
    if (filter === 'active') return ACTIVE_STATUSES.has(job.status) || job.status === 'waiting_for_auth';
    return !['complete', 'failed', 'cancelled'].includes(job.status);
  });

  const shownCount = filter === 'all' ? jobs : visibleJobs;
  const recentJobs = filter === 'unfinished' && shownCount.length === 0
    ? jobs.filter(job => ['complete', 'failed', 'cancelled'].includes(job.status)).slice(0, 5)
    : [];

  return (
    <section className="panel queue" aria-labelledby="downloads-title">
      <div className="panel-header">
        <div className="panel-title-group">
          <h2 id="downloads-title">Queue</h2>
          {counts && (
            <p className="helper tabular" role="status">
              {counts.unfinished} active · {counts.paused} paused · {counts.scheduled} scheduled · {counts.total} total
            </p>
          )}
        </div>
        <div className="filter-pills" role="group" aria-label="Filter queue">
          {([
            ['unfinished', 'Unfinished'],
            ['active', 'Active'],
            ['paused', 'Paused'],
            ['scheduled', 'Scheduled'],
            ['all', 'All loaded'],
          ] as const).map(([key, label]) => (
            <button
              key={key}
              type="button"
              className={`pill ${filter === key ? 'active' : ''}`}
              aria-pressed={filter === key}
              onClick={() => setFilter(key)}
            >
              {label}
            </button>
          ))}
        </div>
      </div>

      {shownCount.length ? (
        <ul className="jobs">
          {shownCount.map(job => {
            const isTerminal = ['complete', 'failed', 'cancelled'].includes(job.status);
            const canPause = !isTerminal
              && !['paused', 'pausing', 'cancelling', 'waiting_for_auth'].includes(job.status)
              && job.resume_mode !== 'not_pausable';
            const canResume = job.status === 'paused';
            const canCancel = !isTerminal && job.status !== 'cancelling';
            const canRetry = ['failed', 'cancelled'].includes(job.status);
            const canSchedule = ['queued', 'scheduled', 'paused', 'retry_wait'].includes(job.status);
            const speedText = job.status === 'downloading' ? formatSpeed(job.speed) : '';
            const etaText = job.status === 'downloading' ? formatEta(job.eta) : '';
            const isIndeterminate = ['probing', 'postprocessing'].includes(job.status)
              || (job.status === 'downloading' && job.progress <= 0);
            const pctText = job.status === 'probing'
              ? 'Inspecting…'
              : job.status === 'postprocessing'
              ? 'Merging…'
              : `${job.progress > 0 && job.progress < 10 ? job.progress.toFixed(1) : Math.round(job.progress)}%`;

            return (
              <li className="job" key={job.id} data-status={job.status}>
                <div className="job-row-top">
                  <div className={`job-icon ${statusTone(job.status)}`} aria-hidden="true">
                    <IconFilm size={16} />
                  </div>
                  <div className="job-heading">
                    <div className="job-title-line">
                      <span className="job-title">{job.title || 'Download'}</span>
                      <span className={`job-status ${statusTone(job.status)}`}>
                        {JOB_STATUS_LABELS[job.status] || job.status}
                      </span>
                    </div>
                    <div className="job-meta tabular">
                      {!isTerminal && <span className="meta-metric">{pctText}</span>}
                      {speedText && <span className="meta-metric accent-text">{speedText}</span>}
                      {job.file_size !== null && <span className="meta-chip">{formatBytes(job.file_size)}</span>}
                      {etaText && <span className="meta-chip">ETA {etaText}</span>}
                      {job.priority !== 0 && (
                        <span className="meta-chip">Priority {job.priority > 0 ? `+${job.priority}` : job.priority}</span>
                      )}
                      {job.job_kind === 'playlist' && <span className="meta-chip">Playlist</span>}
                      {job.scheduled_at && (
                        <span className="meta-chip">Scheduled {formatTimestamp(job.scheduled_at)}</span>
                      )}
                      {!isTerminal && job.status !== 'waiting_for_auth' && (
                        <span className="meta-chip muted-soft">{resumeModeLabel(job)}</span>
                      )}
                    </div>
                  </div>
                </div>

                {!isTerminal && (
                  <progress
                    className={isIndeterminate ? 'is-indeterminate' : undefined}
                    max="100"
                    value={isIndeterminate ? undefined : job.progress}
                    aria-label={(job.title || 'Download') + ' progress'}
                  />
                )}

                {job.file_path && <span className="file-name">{job.file_path}</span>}
                {job.error_code && (
                  <span className="error">
                    {job.error_code}{job.error_message ? `: ${job.error_message}` : ''}
                  </span>
                )}
                {job.status === 'waiting_for_auth' && (
                  <p className="helper">
                    Return to the source page to share fresh cookies or Bearer context from the VidGrab popup, or attach Headers &amp; Bearer above.
                  </p>
                )}
                {job.error_code === 'FORMAT_UNAVAILABLE' && (
                  <p className="helper">
                    Review this media's current formats before starting it again.
                  </p>
                )}
                {(job.status === 'waiting_for_auth' || job.error_code === 'FORMAT_UNAVAILABLE') && (
                  <span className="file-name">{job.url}</span>
                )}

                <div className="job-actions">
                  {canPause && (
                    <button
                      className="ghost compact"
                      type="button"
                      disabled={busy || !connected || hasPendingRequest}
                      onClick={() => onAction(job, 'pause')}
                    >
                      <IconPause size={14} />
                      <span>Pause</span>
                    </button>
                  )}
                  {!isTerminal && job.resume_mode === 'not_pausable' && (
                    <button className="ghost compact" type="button" disabled title={resumeModeLabel(job)}>
                      Pause unavailable
                    </button>
                  )}
                  {canResume && (
                    <button
                      className="primary compact"
                      type="button"
                      disabled={busy || !connected || hasPendingRequest}
                      onClick={() => onAction(job, 'resume')}
                    >
                      <IconPlay size={14} />
                      <span>Resume</span>
                    </button>
                  )}
                  {canRetry && (
                    <button
                      className="secondary compact"
                      type="button"
                      disabled={busy || !connected || hasPendingRequest}
                      onClick={() => onAction(job, 'retry')}
                    >
                      <IconRotateCw size={14} />
                      <span>Retry</span>
                    </button>
                  )}
                  {canSchedule && (
                    <button
                      className="ghost compact"
                      type="button"
                      disabled={busy || !connected || hasPendingRequest}
                      onClick={() => {
                        if (editingScheduleId === job.id) {
                          setEditingScheduleId(null);
                        } else {
                          setEditingScheduleId(job.id);
                          setScheduleDraft(utcIsoToLocalInput(job.scheduled_at));
                        }
                      }}
                    >
                      <IconClock size={14} />
                      <span>{job.scheduled_at ? 'Reschedule' : 'Schedule'}</span>
                    </button>
                  )}
                  {!isTerminal && (
                    <label className="priority-control">
                      <span className="sr-only">Priority for {job.title || 'Download'}</span>
                      <select
                        aria-label={`Priority for ${job.title || job.id}`}
                        value={job.priority}
                        disabled={busy || !connected || hasPendingRequest}
                        onChange={event => onAction(job, 'set_priority', { priority: Number(event.target.value) })}
                      >
                        {[10, 5, 0, -5, -10].map(val => (
                          <option key={val} value={val}>
                            Priority {val > 0 ? `+${val}` : val}
                          </option>
                        ))}
                        {![10, 5, 0, -5, -10].includes(job.priority) && (
                          <option value={job.priority}>Priority {job.priority}</option>
                        )}
                      </select>
                    </label>
                  )}
                  {canCancel && (
                    <button
                      className="ghost compact critical"
                      type="button"
                      disabled={busy || !connected || hasPendingRequest}
                      onClick={() => onAction(job, 'cancel')}
                    >
                      <IconX size={14} />
                      <span>Cancel</span>
                    </button>
                  )}
                  {job.status === 'complete' && job.file_path && (
                    <>
                      <button className="secondary compact" type="button" onClick={() => onOpen(job.id)} disabled={busy}>
                        <IconExternalLink size={14} />
                        <span>Open</span>
                      </button>
                      <button className="ghost compact" type="button" onClick={() => onReveal(job.id)} disabled={busy}>
                        <IconFolder size={14} />
                        <span>Show in folder</span>
                      </button>
                    </>
                  )}
                </div>

                {editingScheduleId === job.id && (
                  <div className="schedule-editor">
                    <input
                      type="datetime-local"
                      aria-label={`Schedule time for ${job.title || job.id}`}
                      value={scheduleDraft}
                      onChange={event => setScheduleDraft(event.target.value)}
                    />
                    <button
                      className="primary compact"
                      type="button"
                      disabled={busy || !connected || hasPendingRequest || !scheduleDraft}
                      onClick={async () => {
                        await onAction(job, 'set_schedule', { scheduled_at: localInputToUtcIso(scheduleDraft) });
                        setEditingScheduleId(null);
                      }}
                    >
                      Apply schedule
                    </button>
                    {job.scheduled_at && (
                      <button
                        className="ghost compact"
                        type="button"
                        disabled={busy || !connected || hasPendingRequest}
                        onClick={async () => {
                          await onAction(job, 'set_schedule', { scheduled_at: null });
                          setEditingScheduleId(null);
                        }}
                      >
                        Run now
                      </button>
                    )}
                  </div>
                )}
              </li>
            );
          })}
        </ul>
      ) : recentJobs.length > 0 ? (
        <div className="recent-downloads">
          <div className="recent-downloads-header">
            <span className="helper">No active downloads · Showing recent completed items</span>
            {onOpenHistory && (
              <button className="link-button" type="button" onClick={onOpenHistory}>
                View all in History ({counts?.history ?? recentJobs.length})
              </button>
            )}
          </div>
          <ul className="recent-jobs">
            {recentJobs.map(job => (
              <li className="recent-job" key={job.id} data-status={job.status}>
                <div className="job-row-top">
                  <div className={`job-icon ${statusTone(job.status)}`} aria-hidden="true">
                    <IconFilm size={16} />
                  </div>
                  <div className="job-heading">
                    <div className="job-title-line">
                      <span className="job-title">{job.title || 'Download'}</span>
                      <span className={`job-status ${statusTone(job.status)}`}>
                        {JOB_STATUS_LABELS[job.status] || job.status}
                      </span>
                    </div>
                    <div className="job-meta tabular">
                      {job.file_size !== null && <span className="meta-chip">{formatBytes(job.file_size)}</span>}
                      {job.completed_at && <span className="meta-chip">{formatTimestamp(job.completed_at)}</span>}
                    </div>
                  </div>
                </div>
                {job.file_path && <span className="file-name">{job.file_path}</span>}
                {job.error_code && (
                  <span className="error">
                    {job.error_code}{job.error_message ? `: ${job.error_message}` : ''}
                  </span>
                )}
                <div className="job-actions">
                  {job.status === 'complete' && job.file_path && (
                    <>
                      <button className="secondary compact" type="button" onClick={() => onOpen(job.id)} disabled={busy}>
                        <IconExternalLink size={14} />
                        <span>Open</span>
                      </button>
                      <button className="ghost compact" type="button" onClick={() => onReveal(job.id)} disabled={busy}>
                        <IconFolder size={14} />
                        <span>Show in folder</span>
                      </button>
                    </>
                  )}
                  {['failed', 'cancelled'].includes(job.status) && (
                    <button
                      className="secondary compact"
                      type="button"
                      disabled={busy || !connected || hasPendingRequest}
                      onClick={() => onAction(job, 'retry')}
                    >
                      <IconRotateCw size={14} />
                      <span>Retry</span>
                    </button>
                  )}
                </div>
              </li>
            ))}
          </ul>
        </div>
      ) : (
        <div className="empty-state">
          <p className="empty">No downloads in this view</p>
          <p className="helper">Paste a video URL, HLS stream, or DevTools cURL command above to start downloading.</p>
        </div>
      )}

      {(filter === 'all' ? hasMoreAll : hasMoreActive) && (
        <div className="load-more-row">
          <button
            className="secondary compact"
            type="button"
            disabled={busy || !connected}
            onClick={() => void onLoadMore(filter === 'all' ? 'all' : 'active')}
          >
            Load more downloads
          </button>
        </div>
      )}
    </section>
  );
}
