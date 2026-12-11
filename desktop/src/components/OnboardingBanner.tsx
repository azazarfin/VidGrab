import type { FullDiagnosticsReport, BrowserConnection } from '../protocol';
import { IconCheck, IconFolder, IconGlobe } from './Icons';

interface Props {
  downloadDir: string;
  diagnostics: FullDiagnosticsReport | null;
  browserConnection?: BrowserConnection;
  busy: boolean;
  onChangeFolder: () => void;
  onOpenBrowserTab: () => void;
  onOpenDiagnosticsTab: () => void;
  onDismiss: () => void;
}

export function OnboardingBanner({
  downloadDir,
  diagnostics,
  browserConnection,
  busy,
  onChangeFolder,
  onOpenBrowserTab,
  onOpenDiagnosticsTab,
  onDismiss,
}: Props) {
  const engineChecks = diagnostics && 'component_checks' in diagnostics.engine
    ? diagnostics.engine.component_checks
    : [];
  const missingTools = engineChecks.filter(item => !item.available);
  const browserRegistered = Boolean(
    browserConnection?.enabled
    && browserConnection.bridge_ready
    && browserConnection.chrome === 'registered'
    && browserConnection.firefox === 'registered',
  );

  return (
    <section className="panel onboarding-banner" aria-labelledby="onboarding-title">
      <div className="panel-header">
        <div className="panel-title-group">
          <h2 id="onboarding-title">Workspace setup</h2>
          <span className="subtle-caption">Confirm your save folder, browser bridge, and optional media tools</span>
        </div>
        <button className="secondary compact" type="button" onClick={onDismiss} disabled={busy}>
          <IconCheck size={14} />
          <span>Finish setup</span>
        </button>
      </div>
      <div className="onboarding-strip">
        <div className="onboarding-cell">
          <span className="item-label">Engine &amp; tools</span>
          {engineChecks.length === 0 ? (
            <span className="item-value">Checking components…</span>
          ) : missingTools.length === 0 ? (
            <span className="item-value status-ok">
              Ready ({engineChecks.map(c => c.name).join(', ')})
            </span>
          ) : (
            <span className="item-value status-warn">
              Optional missing: {missingTools.map(c => c.name).join(', ')}
            </span>
          )}
          <button className="link-button" type="button" onClick={onOpenDiagnosticsTab}>
            Inspect diagnostics
          </button>
        </div>

        <div className="onboarding-cell">
          <span className="item-label">Save location</span>
          <span className="item-value path-text">{downloadDir || 'Loading…'}</span>
          <button className="link-button" type="button" onClick={onChangeFolder} disabled={busy}>
            <IconFolder size={13} /> Choose folder…
          </button>
        </div>

        <div className="onboarding-cell">
          <span className="item-label">Browser extension</span>
          <span className="item-value">
            {browserConnection
              ? (!browserConnection.enabled ? 'Disconnected (standalone only)' : browserRegistered ? 'Bridge registered' : 'Setup required')
              : 'Configure in Browser tab'}
          </span>
          <button className="link-button" type="button" onClick={onOpenBrowserTab}>
            <IconGlobe size={13} /> Set up browser
          </button>
        </div>
      </div>
    </section>
  );
}
