import { useEffect, useRef, useState } from 'react';
import type { ReactNode } from 'react';
import { listen } from '@tauri-apps/api/event';
import {
  applyUpdate,
  checkForUpdates,
  companionSession,
  exportDiagnosticsFile,
  getCompanionStatus,
  getDesktopPreferences,
  getDiagnosticsReport,
  getUpdateStatus,
  installAppImageNative,
  installOptionalTool,
  openDownload,
  openSoftwareManagerNative,
  pickAndImportLegacyConfig,
  pickDownloadFolder,
  quitCompanionNative,
  removeApplicationNative,
  removeOptionalTool,
  restartEngine,
  revealDownload,
  rollbackUpdate,
  setBrowserConnectionNative,
  setDesktopPreferences,
} from './protocol';
import type {
  BrowserConnection,
  DesktopPreferences,
  DesktopPreferencesPatch,
  FullDiagnosticsReport,
  LegacyConfigImport,
  Snapshot,
  ToolProgressEvent,
  UpdateStatus,
} from './protocol';
import type {
  ActionParams,
  ControlState,
  DownloadParams,
  Job,
  SettingsPatch,
  SettingsSnapshot,
} from '../../packages/protocol/generated/client';
import { OnboardingBanner } from './components/OnboardingBanner';
import { AddDownloadCard } from './components/AddDownloadCard';
import { QueueView } from './components/QueueView';
import { HistoryView } from './components/HistoryView';
import { SettingsView } from './components/SettingsView';
import { BrowserView } from './components/BrowserView';
import { DiagnosticsView } from './components/DiagnosticsView';
import {
  IconActivity,
  IconCpu,
  IconDownload,
  IconGlobe,
  IconHistory,
  IconSettings,
} from './components/Icons';

type DesktopTab = 'queue' | 'history' | 'settings' | 'browser' | 'diagnostics';

const CONNECTION_LABELS = {
  starting: 'Starting',
  ready: 'Connected',
  recovering: 'Reconnecting',
  failed: 'Engine stopped',
};

export function App() {
  const [activeTab, setActiveTab] = useState<DesktopTab>('queue');
  const [snapshot, setSnapshot] = useState<Snapshot>({ state: 'starting', tray_available: false });
  const [control, setControl] = useState<ControlState>(companionSession.state);
  const [activeJobs, setActiveJobs] = useState<Job[]>([]);
  const [activeNextAfter, setActiveNextAfter] = useState<string | null>(null);
  const [desktopPrefs, setDesktopPrefs] = useState<DesktopPreferences | null>(null);
  const [diagnostics, setDiagnostics] = useState<FullDiagnosticsReport | null>(null);
  const [updateStatus, setUpdateStatus] = useState<UpdateStatus | null>(null);
  const [legacyImport, setLegacyImport] = useState<LegacyConfigImport | null>(null);
  const [diagnosticsLoading, setDiagnosticsLoading] = useState(false);
  const [toolBusy, setToolBusy] = useState<string | null>(null);
  const [toolProgress, setToolProgress] = useState<ToolProgressEvent | null>(null);
  const [busy, setBusy] = useState(false);
  const [connectionError, setConnectionError] = useState('');
  const [actionError, setActionError] = useState('');
  const [announcement, setAnnouncement] = useState('');
  const [removalError, setRemovalError] = useState('');
  const removalDialog = useRef<HTMLDialogElement>(null);
  const confirmQuitDialog = useRef<HTMLDialogElement>(null);
  const hasActiveRef = useRef(false);
  const nativeActiveRef = useRef(false);
  const engineModeRef = useRef<string | undefined>(undefined);
  const tauriPushActiveRef = useRef(false);
  const refreshTriggerRef = useRef<(() => void) | null>(null);

  function explain(reason: unknown): string {
    const code = (reason as { code?: string })?.code;
    if (code === 'REVISION_CONFLICT') {
      return 'This item changed in another window. Your edits are kept; review its current state before trying again.';
    }
    if (companionSession.pending) {
      return 'The request may have succeeded. Check it before submitting another change.';
    }
    return reason instanceof Error ? reason.message : String(reason);
  }

  async function refreshControl(force = false) {
    const current = await companionSession.sync(force);
    setControl(current);
    return current;
  }

  async function refreshDiagnostics() {
    setDiagnosticsLoading(true);
    try {
      const report = await getDiagnosticsReport();
      setDiagnostics(report);
    } catch (reason) {
      setActionError(explain(reason));
    } finally {
      setDiagnosticsLoading(false);
    }
  }

  async function refreshUpdateStatus() {
    try {
      const next = await getUpdateStatus();
      setUpdateStatus(next);
    } catch {
      // Ignore in mocked/standalone environments or temporary startup gaps.
    }
  }

  useEffect(() => {
    let disposed = false;
    let timeout: ReturnType<typeof setTimeout> | undefined;
    let inFlight = false;
    let queuedAgain = false;

    async function refresh() {
      if (inFlight) {
        queuedAgain = true;
        return;
      }
      inFlight = true;
      clearTimeout(timeout);
      try {
        const [native, versioned] = await Promise.allSettled([
          getCompanionStatus(),
          companionSession.sync(),
        ]);
        if (!disposed) {
          if (native.status === 'fulfilled') {
            setSnapshot(native.value);
            nativeActiveRef.current = native.value.downloads_active === true;
            engineModeRef.current = native.value.engine_mode;
          } else {
            setSnapshot(current => ({ ...current, state: 'recovering' }));
          }
          if (versioned.status === 'fulfilled') setControl(versioned.value);
          else setControl(companionSession.state);
          // Catch start/completion races between /spike/status and events.read immediately.
          if (native.status === 'fulfilled' && versioned.status === 'fulfilled') {
            const nativeBusy = native.value.downloads_active === true;
            const snapshotBusy = (versioned.value.snapshot?.counts?.unfinished ?? 0) > 0;
            if (nativeBusy !== snapshotBusy) {
              queuedAgain = true;
            }
          }
          setConnectionError(
            versioned.status === 'rejected'
              ? explain(versioned.reason)
              : native.status === 'rejected'
              ? explain(native.reason)
              : '',
          );
        }
      } finally {
        inFlight = false;
        if (!disposed) {
          if (queuedAgain) {
            queuedAgain = false;
            timeout = setTimeout(refresh, 100);
          } else {
            // Keep progress bars responsive (450ms) whenever any download is active;
            // drop to a calm heartbeat (1.5s external / 3s embedded) while idle.
            const activeNow = hasActiveRef.current || nativeActiveRef.current;
            const interval = activeNow
              ? 450
              : (tauriPushActiveRef.current && engineModeRef.current === 'rust-embedded' ? 3000 : 1500);
            timeout = setTimeout(refresh, interval);
          }
        }
      }
    }

    let pushCoalesce: ReturnType<typeof setTimeout> | undefined;
    refreshTriggerRef.current = () => {
      if (disposed) return;
      clearTimeout(pushCoalesce);
      pushCoalesce = setTimeout(() => {
        if (!disposed) void refresh();
      }, 40);
    };

    void refresh();
    void getDesktopPreferences().then(prefs => {
      if (!disposed) setDesktopPrefs(prefs);
    }).catch(() => {});
    void getDiagnosticsReport().then(report => {
      if (!disposed) setDiagnostics(report);
    }).catch(() => {});
    void getUpdateStatus().then(status => {
      if (!disposed) setUpdateStatus(status);
    }).catch(() => {});
    return () => {
      disposed = true;
      refreshTriggerRef.current = null;
      clearTimeout(timeout);
      clearTimeout(pushCoalesce);
    };
  }, []);

  useEffect(() => {
    let unlistenQuit: (() => void) | undefined;
    let unlistenTools: (() => void) | undefined;
    let unlistenEngine: (() => void) | undefined;
    let mounted = true;
    void (async () => {
      try {
        const stopQuit = await listen('vidgrab://confirm-quit', () => {
          if (mounted) confirmQuitDialog.current?.showModal();
        });
        if (mounted) unlistenQuit = stopQuit;
        else stopQuit();
        const stopTools = await listen<ToolProgressEvent>('vidgrab://tool-install-progress', event => {
          if (mounted && event.payload) setToolProgress(event.payload);
        });
        if (mounted) unlistenTools = stopTools;
        else stopTools();
        const stopEngine = await listen<{ topic?: string }>('vidgrab://engine-event', () => {
          if (mounted) {
            tauriPushActiveRef.current = true;
            refreshTriggerRef.current?.();
          }
        });
        if (mounted) {
          unlistenEngine = stopEngine;
        } else {
          stopEngine();
        }
      } catch {
        // Ignore in standalone browser renderer tests where Tauri event plugin isn't mocked.
        tauriPushActiveRef.current = false;
      }
    })();
    return () => {
      mounted = false;
      tauriPushActiveRef.current = false;
      if (unlistenQuit) unlistenQuit();
      if (unlistenTools) unlistenTools();
      if (unlistenEngine) unlistenEngine();
    };
  }, []);

  const snapshotCursor = control.snapshot?.cursor ?? null;
  const unfinishedCount = control.snapshot?.counts?.unfinished ?? 0;
  hasActiveRef.current = unfinishedCount > 0;

  useEffect(() => {
    if (!control.connected || !control.snapshot) {
      return;
    }
    if (unfinishedCount <= 0) {
      setActiveJobs([]);
      setActiveNextAfter(null);
      return;
    }
    let cancelled = false;
    void companionSession.read('downloads.list', { view: 'active', limit: 25 }).then(page => {
      if (!cancelled) {
        setActiveJobs(page.jobs);
        setActiveNextAfter(page.next_after);
      }
    }).catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [control.connected, snapshotCursor, unfinishedCount]);

  useEffect(() => {
    if (activeTab === 'diagnostics') {
      void refreshDiagnostics();
    } else if (activeTab === 'settings') {
      void refreshUpdateStatus();
    }
  }, [activeTab]);

  async function enqueueSingle(params: DownloadParams) {
    setBusy(true);
    setActionError('');
    setAnnouncement('');
    try {
      await companionSession.mutate('downloads.enqueue', params);
      await refreshControl();
      setAnnouncement('Download queued.');
    } catch (reason) {
      const message = explain(reason);
      setActionError(message);
      throw new Error(message);
    } finally {
      setBusy(false);
    }
  }

  async function enqueueBatch(items: DownloadParams[]): Promise<{ submitted: number; total: number }> {
    setBusy(true);
    setActionError('');
    setAnnouncement('');
    let submitted = 0;
    try {
      for (const item of items) {
        await companionSession.mutate('downloads.enqueue', item);
        submitted += 1;
      }
      await refreshControl();
      setAnnouncement(`${submitted} download${submitted === 1 ? '' : 's'} queued.`);
      return { submitted, total: items.length };
    } catch (reason) {
      setActionError(explain(reason));
      if (!companionSession.pending) {
        try { await refreshControl(); } catch {}
      }
      return { submitted, total: items.length };
    } finally {
      setBusy(false);
    }
  }

  async function saveDefaults(revision: number, patch: SettingsPatch): Promise<SettingsSnapshot> {
    setBusy(true);
    setActionError('');
    setAnnouncement('');
    try {
      await companionSession.mutate('settings.patch', { expected_revision: revision, patch });
      const current = await refreshControl(true);
      setAnnouncement('Defaults saved.');
      return current.snapshot!.settings;
    } catch (reason) {
      const message = explain(reason);
      setActionError(message);
      throw new Error(message);
    } finally {
      setBusy(false);
    }
  }

  async function jobAction(
    job: Job,
    action: ActionParams['action'],
    extra: { priority?: number; scheduled_at?: string | null } = {},
  ) {
    setBusy(true);
    setActionError('');
    setAnnouncement('');
    try {
      const params: ActionParams = {
        job_id: job.id,
        expected_revision: job.revision,
        action,
        ...extra,
      };
      await companionSession.mutate('downloads.action', params);
      await refreshControl();
      const label = action === 'delete_history'
        ? 'History entry removed (files on disk kept).'
        : 'Download action accepted.';
      setAnnouncement(label);
    } catch (reason) {
      setActionError(explain(reason));
      if (!companionSession.pending) {
        try { await refreshControl(); } catch {}
      }
    } finally {
      setBusy(false);
    }
  }

  async function clearHistory() {
    setBusy(true);
    setActionError('');
    setAnnouncement('');
    try {
      await companionSession.mutate('downloads.clear_history', {});
      await refreshControl();
      setAnnouncement('Finished history cleared (saved files kept).');
    } catch (reason) {
      setActionError(explain(reason));
    } finally {
      setBusy(false);
    }
  }

  async function checkRequest() {
    setBusy(true);
    setActionError('');
    setAnnouncement('');
    try {
      await companionSession.replay();
      await refreshControl(true);
      setAnnouncement('Request checked. Current downloads and settings refreshed.');
    } catch (reason) {
      setActionError(explain(reason));
    } finally {
      setBusy(false);
    }
  }

  async function handleUpdateDesktopPrefs(patch: DesktopPreferencesPatch) {
    setBusy(true);
    setActionError('');
    setAnnouncement('');
    try {
      const updated = await setDesktopPreferences(patch);
      setDesktopPrefs(updated);
      if (patch.onboarding_completed === undefined) {
        setAnnouncement('Desktop preferences saved.');
      }
    } catch (reason) {
      setActionError(explain(reason));
    } finally {
      setBusy(false);
    }
  }

  async function handleOnboardingFolder() {
    if (!control.snapshot) return;
    setActionError('');
    try {
      const picked = await pickDownloadFolder();
      if (!picked) return;
      await saveDefaults(control.snapshot.settings.revision, { download_dir: picked });
    } catch (reason) {
      setActionError(explain(reason));
    }
  }

  async function handleRestartEngine() {
    setBusy(true);
    setActionError('');
    setAnnouncement('');
    try {
      const next = await restartEngine();
      setSnapshot(current => ({ ...current, ...next }));
      await refreshDiagnostics();
      await refreshUpdateStatus();
      setAnnouncement('Engine restart requested.');
    } catch (reason) {
      setActionError(explain(reason));
    } finally {
      setBusy(false);
    }
  }

  async function handleCheckUpdates() {
    setBusy(true);
    setActionError('');
    setAnnouncement('');
    try {
      const next = await checkForUpdates();
      setUpdateStatus(next);
      if (next.last_check?.status === 'update_available') {
        setAnnouncement(`Update v${next.last_check.available_version ?? ''} is available.`);
      } else if (next.last_check?.status === 'up_to_date') {
        setAnnouncement('VidGrab is up to date.');
      } else if (next.last_check?.status === 'offline') {
        setAnnouncement('Update server unreachable; local downloads continue normally.');
      }
    } catch (reason) {
      setActionError(explain(reason));
    } finally {
      setBusy(false);
    }
  }

  async function handleApplyUpdate() {
    setBusy(true);
    setActionError('');
    setAnnouncement('');
    try {
      const next = await applyUpdate();
      setUpdateStatus(next);
      await refreshControl(true).catch(() => {});
      await refreshDiagnostics().catch(() => {});
      setAnnouncement(`Updated engine to v${next.engine_bundle_version}.`);
    } catch (reason) {
      setActionError(explain(reason));
      await refreshUpdateStatus();
    } finally {
      setBusy(false);
    }
  }

  async function handleRollbackUpdate() {
    setBusy(true);
    setActionError('');
    setAnnouncement('');
    try {
      const next = await rollbackUpdate();
      setUpdateStatus(next);
      await refreshControl(true).catch(() => {});
      await refreshDiagnostics().catch(() => {});
      setAnnouncement(`Rolled back engine to v${next.engine_bundle_version}.`);
    } catch (reason) {
      setActionError(explain(reason));
      await refreshUpdateStatus();
    } finally {
      setBusy(false);
    }
  }

  async function handleImportLegacyConfig() {
    if (!control.snapshot) return;
    setBusy(true);
    setActionError('');
    setAnnouncement('');
    try {
      const imported = await pickAndImportLegacyConfig();
      if (!imported) return;
      setLegacyImport(imported);
      if (imported.imported_keys.length > 0) {
        await companionSession.mutate('settings.patch', {
          expected_revision: control.snapshot.settings.revision,
          patch: imported.patch,
        });
        await refreshControl(true);
        setAnnouncement(
          `Imported ${imported.imported_keys.length} setting${imported.imported_keys.length === 1 ? '' : 's'} from legacy config.`,
        );
      } else {
        setAnnouncement('No compatible settings were imported; see warnings below.');
      }
    } catch (reason) {
      setActionError(explain(reason));
    } finally {
      setBusy(false);
    }
  }

  async function handleExportDiagnostics() {
    setBusy(true);
    setActionError('');
    setAnnouncement('');
    try {
      const savedPath = await exportDiagnosticsFile();
      if (savedPath) setAnnouncement(`Diagnostics saved to ${savedPath}.`);
    } catch (reason) {
      setActionError(explain(reason));
    } finally {
      setBusy(false);
    }
  }

  async function handleInstallTool(tool: 'yt-dlp' | 'ffmpeg' | 'quickjs' | 'all') {
    setToolBusy(tool);
    setToolProgress({
      tool,
      stage: 'resolving',
      downloaded_bytes: 0,
      total_bytes: null,
      message: tool === 'all' ? 'Preparing optional tool downloads…' : `Preparing ${tool} download…`,
    });
    setActionError('');
    setAnnouncement('');
    try {
      const updated = await installOptionalTool(tool);
      setDiagnostics(prev => (prev ? { ...prev, optional_tools: updated } : prev));
      await refreshDiagnostics();
      setAnnouncement(
        tool === 'all'
          ? 'Verified media tools installed and ready.'
          : `Verified ${tool} installed and ready.`,
      );
    } catch (reason) {
      setActionError(explain(reason));
    } finally {
      setToolBusy(null);
      setToolProgress(null);
    }
  }

  async function handleRemoveTool(tool: 'yt-dlp' | 'ffmpeg' | 'quickjs') {
    setToolBusy(tool);
    setActionError('');
    setAnnouncement('');
    try {
      const updated = await removeOptionalTool(tool);
      setDiagnostics(prev => (prev ? { ...prev, optional_tools: updated } : prev));
      await refreshDiagnostics();
      setAnnouncement(`Removed VidGrab's managed ${tool} copy.`);
    } catch (reason) {
      setActionError(explain(reason));
    } finally {
      setToolBusy(null);
    }
  }

  async function handleReveal(jobId: string) {
    setActionError('');
    try {
      await revealDownload(jobId);
    } catch (reason) {
      setActionError(explain(reason));
    }
  }

  async function handleOpen(jobId: string) {
    setActionError('');
    try {
      await openDownload(jobId);
    } catch (reason) {
      setActionError(explain(reason));
    }
  }

  async function quit() {
    setBusy(true);
    try {
      await quitCompanionNative();
    } catch (reason) {
      setActionError(String(reason));
      setBusy(false);
    }
  }

  async function setBrowserConnection(enabled: boolean) {
    setBusy(true);
    setActionError('');
    setAnnouncement('');
    try {
      const connection = await setBrowserConnectionNative(enabled);
      setSnapshot(current => ({ ...current, browser_connection: connection, browser_connection_error: undefined }));
      setAnnouncement(enabled ? 'Browser registration saved.' : 'Browser access disconnected. Downloads keep running.');
    } catch (reason) {
      setActionError(String(reason));
    } finally {
      setBusy(false);
    }
  }

  function handleBrowserConnectionUpdated(connection: BrowserConnection) {
    setSnapshot(current => ({ ...current, browser_connection: connection, browser_connection_error: undefined }));
  }

  async function installAppImage() {
    setBusy(true);
    setActionError('');
    setAnnouncement('');
    try {
      const application = await installAppImageNative();
      setSnapshot(current => ({ ...current, application, application_error: undefined }));
      setAnnouncement('Installed in Applications. Your current download session stays open.');
    } catch (reason) {
      setActionError(String(reason));
    } finally {
      setBusy(false);
    }
  }

  async function removeApplication() {
    setBusy(true);
    setRemovalError('');
    try {
      const application = await removeApplicationNative();
      setSnapshot(current => ({ ...current, application }));
      removalDialog.current?.close();
    } catch (reason) {
      setRemovalError(String(reason));
    } finally {
      setBusy(false);
    }
  }

  async function openAppCenter() {
    setActionError('');
    try {
      await openSoftwareManagerNative();
    } catch (reason) {
      setActionError(String(reason));
    }
  }

  function confirmRemoval() {
    setRemovalError('');
    removalDialog.current?.showModal();
  }

  const application = snapshot.application;
  const counts = control.snapshot?.counts;
  const activeDownloads = snapshot.state === 'ready' && (snapshot.downloads_active === true || (counts?.unfinished || 0) > 0);
  const connected = control.connected && snapshot.state === 'ready';
  const mergedJobsMap = new Map<string, Job>();
  for (const job of control.snapshot?.jobs || []) {
    mergedJobsMap.set(job.id, job);
  }
  for (const job of activeJobs) {
    const existing = mergedJobsMap.get(job.id);
    if (!existing || job.revision > existing.revision) {
      mergedJobsMap.set(job.id, job);
    }
  }
  const jobs = [...mergedJobsMap.values()];
  const hasPendingRequest = Boolean(companionSession.pending);
  const showOnboarding = Boolean(desktopPrefs && !desktopPrefs.onboarding_completed);
  const historyRefreshKey = `${control.snapshot?.cursor ?? 0}:${counts?.history ?? 0}:${counts?.total ?? 0}`;
  const isRustEngine = snapshot.engine_mode === 'rust-embedded'
    || control.capabilities?.features?.includes('engine.rust');
  const supportsCustomHeaders = control.capabilities?.features?.includes('auth.custom_headers') !== false;

  async function loadMoreQueue(scope: 'active' | 'all') {
    setBusy(true);
    setActionError('');
    try {
      if (scope === 'active' || activeNextAfter) {
        if (activeNextAfter) {
          const page = await companionSession.read('downloads.list', {
            view: 'active',
            limit: 25,
            after: activeNextAfter,
          });
          setActiveJobs(prev => {
            const byId = new Map(prev.map(item => [item.id, item]));
            for (const item of page.jobs) byId.set(item.id, item);
            return [...byId.values()];
          });
          setActiveNextAfter(page.next_after);
        }
      }
      if (scope === 'all' && control.snapshot?.next_after) {
        setControl(await companionSession.loadMore());
      }
    } catch (reason) {
      setActionError(explain(reason));
    } finally {
      setBusy(false);
    }
  }

  const navItems: Array<{ id: DesktopTab; label: string; icon: ReactNode; count?: number }> = [
    { id: 'queue', label: 'Queue', icon: <IconDownload size={16} />, count: counts?.unfinished },
    { id: 'history', label: 'History', icon: <IconHistory size={16} />, count: counts?.history },
    { id: 'browser', label: 'Browser', icon: <IconGlobe size={16} /> },
    { id: 'settings', label: 'Settings', icon: <IconSettings size={16} /> },
    { id: 'diagnostics', label: 'Diagnostics', icon: <IconActivity size={16} /> },
  ];

  return (
    <div className="app-frame">
      <aside className="rail">
        <div className="rail-sticky">
        <header className="toolbar">
          <div className="brand">
            <img src="/vidgrab.png" alt="" width="28" height="28" />
            <span>VidGrab</span>
          </div>
          <div className="toolbar-status">
            <span className="connection" data-state={snapshot.state} role="status">
              {connected ? 'Connected' : CONNECTION_LABELS[snapshot.state] === 'Connected' ? 'Connecting' : CONNECTION_LABELS[snapshot.state]}
            </span>
          </div>
        </header>

        <nav className="sidebar-nav" aria-label="Manager sections">
          {navItems.map(item => (
            <button
              key={item.id}
              type="button"
              className={`nav-tab ${activeTab === item.id ? 'active' : ''}`}
              data-desktop-tab={item.id}
              aria-current={activeTab === item.id ? 'page' : undefined}
              onClick={() => { setActiveTab(item.id); setAnnouncement(''); }}
            >
              <span className="nav-tab-label">
                {item.icon}
                <span>{item.label}</span>
              </span>
              {item.count !== undefined && <span className="nav-badge tabular">{item.count}</span>}
            </button>
          ))}
        </nav>

        <div className="rail-footer">
          <div className="engine-pill" title="Active download core">
            <IconCpu size={14} />
            <span>{isRustEngine ? 'Rust Core Engine' : 'Companion Engine'}</span>
          </div>
          {snapshot.state === 'failed' && (
            <button className="secondary compact" type="button" onClick={() => void handleRestartEngine()} disabled={busy}>
              Restart engine
            </button>
          )}
        </div>
        </div>
      </aside>

      <div className="content-column">
        <main className="main-panel">
          {connectionError && <p className="error banner-alert" role="alert">{connectionError}</p>}
          {actionError && <p className="error banner-alert" role="alert">{actionError}</p>}
          {hasPendingRequest && (
            <div className="pending-review" role="status">
              <span>Previous request did not return a confirmation. Check its state before retrying.</span>
              <button className="secondary compact" type="button" onClick={() => void checkRequest()} disabled={busy}>
                Check request
              </button>
            </div>
          )}
          {announcement && <p className="announcement" role="status">{announcement}</p>}

          {snapshot.state === 'failed' && (
            <div className="panel engine-failed-card" role="alert">
              <p className="error">The background download engine stopped unexpectedly.</p>
              <button className="primary compact" type="button" onClick={() => void handleRestartEngine()} disabled={busy}>
                Restart engine
              </button>
            </div>
          )}

          {activeTab === 'queue' && (
            <>
              {showOnboarding && (
                <OnboardingBanner
                  downloadDir={control.snapshot?.settings.values.download_dir || ''}
                  diagnostics={diagnostics}
                  browserConnection={snapshot.browser_connection}
                  busy={busy}
                  onChangeFolder={() => void handleOnboardingFolder()}
                  onOpenBrowserTab={() => setActiveTab('browser')}
                  onOpenDiagnosticsTab={() => setActiveTab('diagnostics')}
                  onDismiss={() => void handleUpdateDesktopPrefs({ onboarding_completed: true })}
                />
              )}
              <AddDownloadCard
                busy={busy}
                connected={connected}
                instanceId={control.capabilities?.instance_id || control.snapshot?.instance_id || null}
                supportsCustomHeaders={supportsCustomHeaders}
                defaultFormat={control.snapshot?.settings.values.default_format || ''}
                downloadDir={control.snapshot?.settings.values.download_dir || ''}
                hasPendingRequest={hasPendingRequest}
                onEnqueue={enqueueSingle}
                onBatchEnqueue={enqueueBatch}
                onError={setActionError}
              />
              <QueueView
                jobs={jobs}
                counts={counts}
                hasMoreActive={Boolean(activeNextAfter)}
                hasMoreAll={Boolean(control.snapshot?.next_after || activeNextAfter)}
                busy={busy}
                connected={connected}
                hasPendingRequest={hasPendingRequest}
                onAction={jobAction}
                onLoadMore={loadMoreQueue}
                onReveal={handleReveal}
                onOpen={handleOpen}
                onOpenHistory={() => { setActiveTab('history'); setAnnouncement(''); }}
              />
            </>
          )}

          {activeTab === 'history' && (
            <HistoryView
              connected={connected}
              busy={busy}
              hasPendingRequest={hasPendingRequest}
              refreshKey={historyRefreshKey}
              counts={counts}
              onAction={jobAction}
              onClearHistory={clearHistory}
              onReveal={handleReveal}
              onOpen={handleOpen}
              onError={setActionError}
            />
          )}

          {activeTab === 'settings' && (
            <SettingsView
              settings={control.snapshot?.settings || null}
              desktopPrefs={desktopPrefs}
              updateStatus={updateStatus}
              legacyImport={legacyImport}
              activeDownloads={activeDownloads}
              busy={busy}
              connected={connected}
              onSaveDefaults={saveDefaults}
              onReloadDefaults={async () => (await refreshControl(true)).snapshot!.settings}
              onPickFolder={pickDownloadFolder}
              onUpdateDesktopPrefs={handleUpdateDesktopPrefs}
              onCheckUpdates={handleCheckUpdates}
              onApplyUpdate={handleApplyUpdate}
              onRollbackUpdate={handleRollbackUpdate}
              onImportLegacyConfig={handleImportLegacyConfig}
            />
          )}

          {activeTab === 'browser' && (
            <BrowserView
              browserConnection={snapshot.browser_connection}
              browserConnectionError={snapshot.browser_connection_error}
              extensionAssets={snapshot.extension_assets}
              lastBrowserHandshake={snapshot.last_browser_handshake}
              application={application}
              applicationError={snapshot.application_error}
              busy={busy}
              activeDownloads={activeDownloads}
              onSetBrowserConnection={setBrowserConnection}
              onUpdateBrowserConnection={handleBrowserConnectionUpdated}
              onInstallAppImage={installAppImage}
              onOpenSoftwareManager={openAppCenter}
              onConfirmRemoval={confirmRemoval}
            />
          )}

          {activeTab === 'diagnostics' && (
            <DiagnosticsView
              report={diagnostics}
              loading={diagnosticsLoading}
              busy={busy}
              toolBusy={toolBusy}
              toolProgress={toolProgress}
              onRefresh={refreshDiagnostics}
              onRestartEngine={handleRestartEngine}
              onExportDiagnostics={handleExportDiagnostics}
              onInstallTool={handleInstallTool}
              onRemoveTool={handleRemoveTool}
            />
          )}
        </main>

        <footer className="footer">
          <p>
            {snapshot.tray_available && desktopPrefs?.close_to_tray !== false
              ? 'Closing this window keeps VidGrab running in the tray.'
              : !snapshot.tray_available
              ? 'This desktop has no tray. Keep this window open; use Quit VidGrab to close the app.'
              : 'Closing this window quits VidGrab.'}
          </p>
          <button
            className="ghost compact"
            type="button"
            onClick={() => {
              if (activeDownloads) {
                confirmQuitDialog.current?.showModal();
              } else {
                void quit();
              }
            }}
            disabled={busy}
          >
            Quit VidGrab
          </button>
        </footer>
      </div>

      <dialog className="removal-dialog" ref={removalDialog} aria-labelledby="remove-title" aria-describedby="remove-description">
        <h2 id="remove-title">{application?.kind === 'appimage' ? 'Remove the installed copy?' : 'Prepare to remove VidGrab?'}</h2>
        <p id="remove-description">
          {application?.kind === 'appimage'
            ? 'VidGrab will disconnect browser access, quit and remove its installed AppImage and Applications shortcut. Your history and saved files are kept.'
            : application?.kind === 'windows'
            ? 'VidGrab will disconnect browser access, quit and open Installed apps. Uninstall VidGrab there. Your history and saved files are kept.'
            : 'VidGrab will disconnect browser access, quit and open App Center. Use Manage to uninstall the Ubuntu package. Your history and saved files are kept.'}
        </p>
        {activeDownloads && <p className="helper">Finish active downloads before removing VidGrab.</p>}
        {removalError && <p className="error" role="alert">{removalError}</p>}
        <div className="dialog-actions">
          <button className="secondary" type="button" autoFocus disabled={busy} onClick={() => removalDialog.current?.close()}>
            Keep VidGrab
          </button>
          <button className="secondary critical" type="button" disabled={busy || activeDownloads} onClick={() => void removeApplication()}>
            {busy ? 'Working…' : application?.kind === 'appimage' ? 'Remove and quit' : 'Disconnect and quit'}
          </button>
        </div>
      </dialog>

      <dialog className="removal-dialog" ref={confirmQuitDialog} aria-labelledby="quit-title" aria-describedby="quit-description">
        <h2 id="quit-title">Quit VidGrab while downloads are active?</h2>
        <p id="quit-description">
          Active downloads will pause or stop safely and resume when you reopen VidGrab.
        </p>
        <div className="dialog-actions">
          <button className="secondary" type="button" autoFocus onClick={() => confirmQuitDialog.current?.close()} disabled={busy}>
            Keep running
          </button>
          <button
            className="secondary critical"
            type="button"
            disabled={busy}
            onClick={() => {
              confirmQuitDialog.current?.close();
              void quit();
            }}
          >
            Quit VidGrab
          </button>
        </div>
      </dialog>
    </div>
  );
}
