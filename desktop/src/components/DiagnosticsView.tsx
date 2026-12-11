import { useState } from 'react';
import type { FullDiagnosticsReport, ManagedToolInfo, ToolProgressEvent } from '../protocol';
import { formatBytes } from './format';

interface Props {
  report: FullDiagnosticsReport | null;
  loading: boolean;
  busy: boolean;
  toolBusy: string | null;
  toolProgress: ToolProgressEvent | null;
  onRefresh: () => Promise<void>;
  onRestartEngine: () => Promise<void>;
  onExportDiagnostics: () => Promise<void>;
  onInstallTool: (tool: 'yt-dlp' | 'ffmpeg' | 'quickjs' | 'all') => Promise<void>;
  onRemoveTool: (tool: 'yt-dlp' | 'ffmpeg' | 'quickjs') => Promise<void>;
}

function fallbackToolsFromReport(report: FullDiagnosticsReport | null): ManagedToolInfo[] {
  const checks = report && 'component_checks' in report.engine ? report.engine.component_checks : [];
  const ytdlp = checks.find(c => c.name === 'yt-dlp');
  const ffmpeg = checks.find(c => c.name === 'ffmpeg');
  const jsrt = checks.find(c => c.name === 'js-runtime' || c.name === 'deno');
  return [
    {
      id: 'yt-dlp',
      name: 'yt-dlp',
      description: 'Unlocks YouTube and 1,800+ video sites (direct, HLS & DASH streams already run natively in Rust; auto-installs on first use)',
      installed: Boolean(ytdlp?.available),
      managed: false,
      source: ytdlp?.available ? 'system' : 'missing',
      version: ytdlp?.version ?? null,
      path: null,
      download_size_hint: '~30 MB',
      license: 'The Unlicense',
      supported_on_platform: true,
    },
    {
      id: 'ffmpeg',
      name: 'FFmpeg & ffprobe',
      description: 'Unlocks MP4/MKV container remuxing, separate audio+video merging, and MP3/AAC extraction (auto-installs when needed)',
      installed: Boolean(ffmpeg?.available),
      managed: false,
      source: ffmpeg?.available ? 'system' : 'missing',
      version: ffmpeg?.version ?? null,
      path: null,
      download_size_hint: '~85 MB',
      license: 'GPL-3.0',
      supported_on_platform: true,
    },
    {
      id: 'quickjs',
      name: 'QuickJS-ng (JS engine)',
      description: 'Tiny built-in JavaScript engine used by yt-dlp to solve YouTube player challenges (no Deno or Node.js required)',
      installed: Boolean(jsrt?.available),
      managed: false,
      source: jsrt?.available ? 'bundled' : 'missing',
      version: jsrt?.version ?? null,
      path: null,
      download_size_hint: '~2 MB',
      license: 'MIT',
      supported_on_platform: true,
    },
  ];
}

function sourceBadgeLabel(tool: ManagedToolInfo): string {
  if (!tool.installed) return 'On-demand';
  if (tool.source === 'managed') return 'Managed';
  if (tool.source === 'bundled') return 'Bundled';
  return 'System PATH';
}

export function DiagnosticsView({
  report,
  loading,
  busy,
  toolBusy,
  toolProgress,
  onRefresh,
  onRestartEngine,
  onExportDiagnostics,
  onInstallTool,
  onRemoveTool,
}: Props) {
  const [copyStatus, setCopyStatus] = useState('');
  const engine = report && 'component_checks' in report.engine ? report.engine : null;
  const engineError = report && 'error' in report.engine ? report.engine.error : null;
  const managedTools = report?.optional_tools?.tools?.length
    ? report.optional_tools.tools
    : fallbackToolsFromReport(report);
  const missingSupportedCount = managedTools.filter(t => !t.installed && t.supported_on_platform).length;

  async function handleCopyDiagnostics() {
    if (!report) return;
    setCopyStatus('');
    const serialized = JSON.stringify(report, null, 2);
    try {
      if (navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(serialized);
      } else {
        throw new Error('Clipboard API unavailable');
      }
      setCopyStatus('Redacted diagnostics copied to clipboard.');
    } catch {
      const textarea = document.createElement('textarea');
      textarea.value = serialized;
      textarea.setAttribute('readonly', '');
      textarea.style.position = 'fixed';
      textarea.style.opacity = '0';
      document.body.appendChild(textarea);
      textarea.select();
      const copied = document.execCommand('copy');
      textarea.remove();
      setCopyStatus(
        copied
          ? 'Redacted diagnostics copied to clipboard.'
          : 'Could not access clipboard; use Export report instead.',
      );
    }
  }

  return (
    <div className="diagnostics-stack">
      <section className="card" aria-labelledby="diagnostics-heading">
        <div className="card-header">
          <div>
            <h2 id="diagnostics-heading">Diagnostics &amp; components</h2>
            <p className="helper">
              Inspect bundled dependencies, storage health, recent redacted errors, or recover the engine.
            </p>
          </div>
          <div className="inline-actions">
            <button className="secondary compact" type="button" onClick={() => void onRefresh()} disabled={busy || loading || Boolean(toolBusy)}>
              {loading ? 'Checking…' : 'Refresh'}
            </button>
            <button className="secondary compact" type="button" onClick={() => void handleCopyDiagnostics()} disabled={busy || !report}>
              Copy redacted diagnostics
            </button>
            <button className="secondary compact" type="button" onClick={() => void onExportDiagnostics()} disabled={busy}>
              Export report…
            </button>
            <button className="secondary compact critical" type="button" onClick={() => void onRestartEngine()} disabled={busy || Boolean(toolBusy)}>
              Restart engine
            </button>
          </div>
        </div>
        {copyStatus && <p className="announcement" role="status">{copyStatus}</p>}

        {report && (
          <dl className="browser-registration">
            <div>
              <dt>Supervisor state</dt>
              <dd>{report.supervisor.state}</dd>
            </div>
            <div>
              <dt>Engine generation</dt>
              <dd>{report.supervisor.engine_generation ?? 1}</dd>
            </div>
            {report.updates && !report.updates.error && (
              <>
                <div>
                  <dt>App / engine version</dt>
                  <dd>
                    v{report.updates.app_version} (engine v{report.updates.engine_bundle_version}, {report.updates.channel})
                  </dd>
                </div>
                <div>
                  <dt>Backups stored</dt>
                  <dd>{report.updates.backups_count ?? 0}</dd>
                </div>
              </>
            )}
            <div>
              <dt>Tray host</dt>
              <dd>{report.desktop_preferences.tray_available ? 'Available' : 'Unavailable (visible-window fallback)'}</dd>
            </div>
            {engine && (
              <>
                <div>
                  <dt>Media mode</dt>
                  <dd>{engine.media_mode}</dd>
                </div>
                <div>
                  <dt>Database schema</dt>
                  <dd>v{engine.schema_version}</dd>
                </div>
                <div>
                  <dt>Download folder</dt>
                  <dd className="path-text">
                    {engine.download_dir} ({engine.download_dir_writable ? 'writable' : 'not writable'})
                  </dd>
                </div>
                <div>
                  <dt>Free disk space</dt>
                  <dd>{formatBytes(engine.disk_free_bytes)}</dd>
                </div>
              </>
            )}
          </dl>
        )}

        {report?.updates?.rollback_notice && (
          <p className="warning-banner" role="status">{report.updates.rollback_notice}</p>
        )}

        {engineError && <p className="error" role="alert">Engine diagnostics unavailable: {engineError}</p>}
      </section>

      <section className="card optional-tools-card" aria-labelledby="optional-tools-heading">
        <div className="card-header">
          <div>
            <h3 id="optional-tools-heading">Optional media tools (auto-managed)</h3>
            <p className="helper">
              Direct HTTP, HLS &amp; DASH run natively in Rust, and QuickJS-ng is built in. Missing tools auto-download with SHA-256 verification the first time a site needs them, or you can pre-install them here.
            </p>
          </div>
          {missingSupportedCount > 0 && (
            <div className="inline-actions">
              <button
                className="primary compact"
                type="button"
                disabled={busy || Boolean(toolBusy)}
                onClick={() => void onInstallTool('all')}
              >
                {toolBusy === 'all' ? 'Installing…' : `Install missing (${missingSupportedCount})`}
              </button>
            </div>
          )}
        </div>

        {toolProgress && toolBusy && (
          <div className="tool-progress-strip" role="status">
            <div className="tool-progress-head">
              <span>{toolProgress.message}</span>
              <span className="tabular muted-soft">
                {toolProgress.total_bytes
                  ? `${formatBytes(toolProgress.downloaded_bytes)} / ${formatBytes(toolProgress.total_bytes)}`
                  : toolProgress.downloaded_bytes > 0
                  ? formatBytes(toolProgress.downloaded_bytes)
                  : toolProgress.stage}
              </span>
            </div>
            <progress
              max={toolProgress.total_bytes || 100}
              value={toolProgress.total_bytes ? toolProgress.downloaded_bytes : undefined}
            />
          </div>
        )}

        <ul className="optional-tools-list">
          {managedTools.map(tool => {
            const isWorking = toolBusy === tool.id || toolBusy === 'all';
            const canAct = tool.supported_on_platform && !busy && !toolBusy;
            const toolId: 'yt-dlp' | 'ffmpeg' | 'quickjs' =
              tool.id === 'yt-dlp' ? 'yt-dlp' : tool.id === 'quickjs' ? 'quickjs' : 'ffmpeg';
            return (
              <li className="optional-tool-row" key={tool.id}>
                <div className="tool-row-main">
                  <div className="tool-row-head">
                    <strong>{tool.name}</strong>
                    <span className={`tag ${tool.installed ? 'tag-success' : 'tag-muted'}`}>
                      {sourceBadgeLabel(tool)}
                    </span>
                    <span className="tag tag-muted">{tool.license}</span>
                    <span className="muted-soft tabular">{tool.download_size_hint}</span>
                  </div>
                  <p className="helper">{tool.description}</p>
                  {tool.version && <p className="file-name">{tool.version}</p>}
                  {tool.path && <p className="file-name">{tool.path}</p>}
                </div>
                <div className="tool-row-actions">
                  {tool.supported_on_platform ? (
                    <button
                      className={tool.installed ? 'secondary compact' : 'primary compact'}
                      type="button"
                      disabled={!canAct}
                      onClick={() => void onInstallTool(toolId)}
                    >
                      {isWorking
                        ? 'Working…'
                        : tool.managed
                        ? 'Update'
                        : tool.installed
                        ? 'Install managed'
                        : 'Install'}
                    </button>
                  ) : (
                    <span className="tag tag-muted">Use OS package</span>
                  )}
                  {tool.managed && (
                    <button
                      className="ghost compact critical"
                      type="button"
                      disabled={busy || Boolean(toolBusy)}
                      onClick={() => void onRemoveTool(toolId)}
                    >
                      Remove
                    </button>
                  )}
                </div>
              </li>
            );
          })}
        </ul>
      </section>

      {engine && (
        <section className="card" aria-labelledby="components-heading">
          <h3 id="components-heading">Components</h3>
          <ul className="components-list">
            {engine.component_checks.map(item => {
              const isOnDemand = !item.available && Boolean(item.error && /^(On-demand|Optional):/i.test(item.error));
              return (
                <li className="component-row" key={item.name}>
                  <div>
                    <strong>{item.name}</strong>
                    {item.error && <p className={isOnDemand ? 'helper' : 'error'}>{item.error}</p>}
                  </div>
                  <span className={item.available ? 'status-ok' : isOnDemand ? 'tag tag-muted' : 'status-warn'}>
                    {item.available ? (item.version || 'Available') : isOnDemand ? 'On-demand' : 'Missing'}
                  </span>
                </li>
              );
            })}
          </ul>
        </section>
      )}

      {engine && (
        <section className="card" aria-labelledby="recent-errors-heading">
          <h3 id="recent-errors-heading">Recent redacted errors</h3>
          {engine.recent_errors.length ? (
            <ul className="recent-errors">
              {engine.recent_errors.map((line, index) => (
                <li key={index} className="path-text">{line}</li>
              ))}
            </ul>
          ) : (
            <p className="helper">No recent errors recorded.</p>
          )}
        </section>
      )}

      {report?.engine_log_tail && report.engine_log_tail.length > 0 && (
        <section className="card" aria-labelledby="engine-log-heading">
          <h3 id="engine-log-heading">Engine log tail (redacted)</h3>
          <ul className="log-tail-list">
            {report.engine_log_tail.map((line, index) => (
              <li key={index} className="path-text">{line}</li>
            ))}
          </ul>
        </section>
      )}
    </div>
  );
}
