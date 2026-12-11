import { useEffect, useState } from 'react';
import type {
  ApplicationStatus,
  BrowserConnection,
  BrowserTargetStatus,
  ExtensionAssetsInfo,
} from '../protocol';
import {
  connectSelectedBrowsersNative,
  detectBrowsersNative,
  installBrowserExtensionNative,
  revealExtensionFolderNative,
} from '../protocol';
import { IconCheck, IconCopy, IconDownload, IconFolder, IconGlobe, IconPlus, IconX } from './Icons';

interface Props {
  browserConnection?: BrowserConnection;
  browserConnectionError?: string;
  extensionAssets?: ExtensionAssetsInfo;
  lastBrowserHandshake?: number | null;
  application?: ApplicationStatus;
  applicationError?: string;
  busy: boolean;
  activeDownloads: boolean;
  onSetBrowserConnection: (enabled: boolean) => Promise<void>;
  onUpdateBrowserConnection?: (connection: BrowserConnection) => void;
  onInstallAppImage: () => Promise<void>;
  onOpenSoftwareManager: () => Promise<void>;
  onConfirmRemoval: () => void;
}

const BROWSER_STATES = {
  missing: 'Not registered',
  registered: 'Registered',
  conflict: 'Another installation',
};

function formatHandshake(epochSecs?: number | null): string {
  if (!epochSecs) return 'Waiting for first click in extension';
  const diff = Math.max(0, Math.floor(Date.now() / 1000) - epochSecs);
  if (diff < 60) return `Verified live (${diff <= 2 ? 'just now' : `${diff}s ago`})`;
  if (diff < 3600) return `Verified live (${Math.floor(diff / 60)}m ago)`;
  return 'Verified live in this session';
}

export function BrowserView({
  browserConnection,
  browserConnectionError,
  extensionAssets,
  lastBrowserHandshake,
  application,
  applicationError,
  busy,
  activeDownloads,
  onSetBrowserConnection,
  onUpdateBrowserConnection,
  onInstallAppImage,
  onOpenSoftwareManager,
  onConfirmRemoval,
}: Props) {
  const [detectedFallback, setDetectedFallback] = useState<BrowserTargetStatus[]>([]);
  const [selectedIds, setSelectedIds] = useState<string[]>([]);
  const [customIdInput, setCustomIdInput] = useState('');
  const [wizardMessage, setWizardMessage] = useState('');
  const [wizardError, setWizardError] = useState('');
  const [working, setWorking] = useState(false);
  const [installingBrowser, setInstallingBrowser] = useState<string | null>(null);

  const browsers: BrowserTargetStatus[] = browserConnection?.browsers?.length
    ? browserConnection.browsers
    : detectedFallback;

  useEffect(() => {
    if (browserConnection?.browsers?.length) {
      setSelectedIds(prev => (
        prev.length
          ? prev
          : browserConnection.browsers!
              .filter(b => b.installed || b.state === 'registered' || b.id === 'chrome' || b.id === 'firefox')
              .map(b => b.id)
      ));
      return;
    }
    if (browserConnection !== undefined) {
      return;
    }
    let cancelled = false;
    void detectBrowsersNative()
      .then(res => {
        if (!cancelled && Array.isArray(res?.browsers)) {
          setDetectedFallback(res.browsers);
          setSelectedIds(
            res.browsers
              .filter(b => b.installed || b.id === 'chrome' || b.id === 'firefox')
              .map(b => b.id),
          );
        }
      })
      .catch(() => {});
    return () => { cancelled = true; };
  }, [browserConnection]);

  const registered = Boolean(
    browserConnection?.enabled
    && browserConnection.bridge_ready
    && browserConnection.chrome === 'registered'
    && browserConnection.firefox === 'registered',
  );

  const chromeOrigin = browserConnection?.chrome_origin || 'chrome-extension://ikjpekhbbaehdhigakbahlhafaojbjpm/';
  const chromeId = chromeOrigin.replace(/^chrome-extension:\/\//, '').replace(/\/$/, '');
  const firefoxId = browserConnection?.firefox_id || 'vidgrab@azaz.local';
  const customOrigins = browserConnection?.custom_chrome_origins || [];
  const hasFlatpakFirefox = browsers.some(b => b.id === 'firefox_flatpak' && b.installed);
  const handshakeLive = Boolean(lastBrowserHandshake);
  const primaryChromium = browsers.find(b => b.family === 'chromium' && b.installed)
    || browsers.find(b => b.id === 'chrome')
    || { id: 'chrome', name: 'Google Chrome', family: 'chromium', installed: false, state: 'missing' as const, manifest_path: '' };
  const primaryFirefox = browsers.find(b => b.family === 'firefox' && b.installed)
    || browsers.find(b => b.id === 'firefox')
    || { id: 'firefox', name: 'Mozilla Firefox', family: 'firefox', installed: false, state: 'missing' as const, manifest_path: '' };
  const hasChromiumStore = Boolean(extensionAssets?.chrome_store_id || extensionAssets?.edge_store_id);
  const hasSignedFirefox = Boolean(extensionAssets?.firefox_signed_xpi || extensionAssets?.firefox_amo_url);

  async function copyText(text: string, label: string) {
    try {
      await navigator.clipboard.writeText(text);
      setWizardMessage(`Copied ${label}.`);
      setWizardError('');
    } catch {
      setWizardError(`Could not copy ${label} automatically.`);
    }
  }

  async function handleOpenExtensionFolder(family?: 'chromium' | 'firefox') {
    setWizardError('');
    setWizardMessage('');
    try {
      const folder = await revealExtensionFolderNative(family);
      let copied = false;
      try {
        await navigator.clipboard.writeText(folder);
        copied = true;
      } catch {
        // Clipboard permission is optional.
      }
      setWizardMessage(
        copied
          ? `Opened extension folder (${folder}) and copied its path to the clipboard.`
          : `Opened extension folder: ${folder}`,
      );
    } catch (reason) {
      setWizardError(reason instanceof Error ? reason.message : String(reason));
    }
  }

  async function handleInstallExtension(browserId: string) {
    setInstallingBrowser(browserId);
    setWorking(true);
    setWizardError('');
    setWizardMessage('');
    try {
      const result = await installBrowserExtensionNative(browserId);
      if (result.browser_connection) {
        onUpdateBrowserConnection?.(result.browser_connection);
      }
      if (result.bridge_error) {
        setWizardError(result.bridge_error);
      }
      let copied = false;
      if (result.plan.mode === 'unpacked_guided' && result.plan.folder_path) {
        try {
          await navigator.clipboard.writeText(result.plan.folder_path);
          copied = true;
        } catch {
          // Clipboard permission is optional.
        }
      }
      setWizardMessage(
        copied
          ? `${result.plan.message} Folder path copied to clipboard.`
          : result.plan.message,
      );
    } catch (reason) {
      setWizardError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setInstallingBrowser(null);
      setWorking(false);
    }
  }

  async function handleConnectSelected(nextCustomOrigins?: string[]) {
    setWorking(true);
    setWizardError('');
    setWizardMessage('');
    try {
      const updated = await connectSelectedBrowsersNative(
        selectedIds.length ? selectedIds : undefined,
        nextCustomOrigins ?? customOrigins,
      );
      onUpdateBrowserConnection?.(updated);
      setWizardMessage('Native bridge registered for selected browsers.');
    } catch (reason) {
      setWizardError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setWorking(false);
    }
  }

  async function handleAddCustomChromeId() {
    const raw = customIdInput.trim().replace(/^chrome-extension:\/\//, '').replace(/\/$/, '');
    if (!/^[a-p]{32}$/.test(raw)) {
      setWizardError('Enter a valid 32-letter Chromium extension ID (found on chrome://extensions).');
      return;
    }
    const next = [...new Set([...customOrigins, `chrome-extension://${raw}/`])];
    await handleConnectSelected(next);
    setCustomIdInput('');
  }

  async function handleRemoveCustomChromeId(origin: string) {
    const next = customOrigins.filter(item => item !== origin);
    await handleConnectSelected(next);
  }

  return (
    <div className="browser-stack">
      <section className="panel browser-connections" aria-labelledby="browser-title">
        <div className="panel-header">
          <div className="panel-title-group">
            <h2 id="browser-title">Browser connections</h2>
            <p className="browser-connection-summary" role="status">
              {browserConnection
                ? (!browserConnection.enabled
                  ? 'Disconnected'
                  : registered
                  ? 'Registered for Chrome and Firefox'
                  : 'Connection needs repair')
                : 'Native bridge setup'}
            </p>
          </div>
          <div className={`handshake-pill ${handshakeLive ? 'is-live' : ''}`} role="status">
            <span className="status-dot" aria-hidden="true" />
            <span>{formatHandshake(lastBrowserHandshake)}</span>
          </div>
        </div>

        <p className="helper">
          Connecting a browser takes two parts: registering VidGrab’s native bridge here, then adding the VidGrab extension inside your browser.
        </p>

        {/* Step 1: Auto-detected browser list & native bridge registration */}
        <div className="wizard-step">
          <div className="step-header">
            <span className={`step-badge ${registered ? 'done' : ''}`}>
              {registered ? <IconCheck size={13} /> : '1'}
            </span>
            <div>
              <h3>Register native bridge</h3>
              <p className="helper">Allows the browser extension to send videos and volatile Bearer/cookie auth directly to VidGrab.</p>
            </div>
          </div>

          {browserConnection ? (
            <>
              {browsers.length > 0 ? (
                <div className="browser-grid" role="list" aria-label="Detected browsers">
                  {browsers.map(item => {
                    const checked = selectedIds.includes(item.id);
                    return (
                      <div className={`browser-row ${item.installed ? 'is-installed' : ''}`} key={item.id} role="listitem">
                        <label className="checkbox-label">
                          <input
                            type="checkbox"
                            checked={checked}
                            disabled={busy || working}
                            onChange={event => {
                              const on = event.target.checked;
                              setSelectedIds(prev => (on ? [...new Set([...prev, item.id])] : prev.filter(id => id !== item.id)));
                            }}
                          />
                          <span className="browser-name">{item.name}</span>
                        </label>
                        <div className="browser-row-badges">
                          <span className={`tag ${item.installed ? 'tag-success' : 'tag-muted'}`}>
                            {item.installed ? 'Installed' : 'Not detected'}
                          </span>
                          <span className={`tag ${item.state === 'registered' ? 'tag-accent' : item.state === 'conflict' ? 'tag-error' : 'tag-muted'}`}>
                            {BROWSER_STATES[item.state]}
                          </span>
                          {item.installed && (
                            <button
                              className="secondary compact"
                              type="button"
                              disabled={busy || working}
                              data-install-browser={item.id}
                              onClick={() => void handleInstallExtension(item.id)}
                            >
                              <IconDownload size={13} />
                              <span>{installingBrowser === item.id ? 'Opening…' : 'Install extension'}</span>
                            </button>
                          )}
                        </div>
                      </div>
                    );
                  })}
                </div>
              ) : (
                <dl className="kv-list browser-registration">
                  <div>
                    <dt>Google Chrome</dt>
                    <dd>{BROWSER_STATES[browserConnection.chrome]}</dd>
                  </div>
                  <div>
                    <dt>Firefox</dt>
                    <dd>{BROWSER_STATES[browserConnection.firefox]}</dd>
                  </div>
                </dl>
              )}

              <div className="connection-actions">
                {!registered && (
                  <button
                    className="primary"
                    type="button"
                    disabled={busy || working}
                    data-connection-action="connect"
                    onClick={() => void onSetBrowserConnection(true)}
                  >
                    <IconGlobe size={15} />
                    <span>{browserConnection.enabled ? 'Repair connection' : 'Connect browsers'}</span>
                  </button>
                )}
                {browsers.length > 0 && browserConnection.enabled && (
                  <button
                    className="secondary"
                    type="button"
                    disabled={busy || working || selectedIds.length === 0}
                    onClick={() => void handleConnectSelected()}
                  >
                    Apply to selected browsers ({selectedIds.length})
                  </button>
                )}
                {browserConnection.enabled && (
                  <button
                    className="secondary"
                    type="button"
                    disabled={busy || working}
                    data-connection-action="disconnect"
                    onClick={() => void onSetBrowserConnection(false)}
                  >
                    Disconnect browsers
                  </button>
                )}
              </div>
              <p className="helper">
                Disconnecting preserves your downloads and history, and stays in effect when VidGrab reopens.
              </p>
            </>
          ) : (
            <p className="helper">
              {browserConnectionError
                ? 'The browser connection settings need attention.'
                : 'Browser connection controls are available in packaged builds.'}
            </p>
          )}
          {browserConnectionError && <p className="error" role="alert">{browserConnectionError}</p>}
        </div>

        {/* Step 2: 1-click extension installer + custom unpacked ID authorization */}
        <div className="wizard-step">
          <div className="step-header">
            <span className={`step-badge ${handshakeLive ? 'done' : ''}`}>
              {handshakeLive ? <IconCheck size={13} /> : '2'}
            </span>
            <div>
              <h3>Install the VidGrab browser extension</h3>
              <p className="helper">
                VidGrab bundles ready-to-load Chromium and Firefox extensions inside the app. Use <strong>Install</strong> below to connect the bridge, open your browser, and load the extension in one step.
              </p>
            </div>
          </div>

          <div className="extension-install-columns">
            <div className="install-guide-col">
              <h4>Chrome, Brave, Edge, Chromium &amp; Vivaldi</h4>
              {hasChromiumStore ? (
                <ol className="clean-steps">
                  <li>Click <strong>Install in {primaryChromium.name}</strong> to register the external extension and open the store prompt.</li>
                  <li>Click <strong>Add / Enable extension</strong> when your browser prompts you.</li>
                </ol>
              ) : (
                <ol className="clean-steps">
                  <li>Click <strong>Install in {primaryChromium.name}</strong> — VidGrab registers the bridge, opens <code>chrome://extensions</code>, opens the bundled <code>chromium/</code> folder, and copies its path.</li>
                  <li>Turn on <strong>Developer mode</strong> (top right), click <strong>Load unpacked</strong>, and press <strong>Ctrl+V</strong> to select the folder.</li>
                </ol>
              )}
              <div className="inline-actions">
                <button
                  className="primary compact"
                  type="button"
                  disabled={busy || working}
                  onClick={() => void handleInstallExtension(primaryChromium.id)}
                >
                  <IconDownload size={14} />
                  <span>{installingBrowser === primaryChromium.id ? 'Opening…' : `Install in ${primaryChromium.name}`}</span>
                </button>
                <button
                  className="secondary compact"
                  type="button"
                  disabled={busy || working}
                  onClick={() => void handleOpenExtensionFolder('chromium')}
                >
                  <IconFolder size={14} />
                  <span>Open Chromium folder</span>
                </button>
                <button className="ghost compact" type="button" onClick={() => void copyText(chromeId, 'Chrome extension ID')}>
                  <IconCopy size={14} />
                  <span>Copy ID</span>
                </button>
              </div>
            </div>

            <div className="install-guide-col">
              <h4>Firefox, Zen &amp; LibreWolf</h4>
              {hasSignedFirefox ? (
                <ol className="clean-steps">
                  <li>Click <strong>Install in {primaryFirefox.name}</strong> — VidGrab sideloads the signed add-on and opens Firefox’s confirmation prompt.</li>
                  <li>Click <strong>Add</strong> when Firefox asks to install VidGrab.</li>
                </ol>
              ) : (
                <ol className="clean-steps">
                  <li>Click <strong>Install in {primaryFirefox.name}</strong> — VidGrab registers the bridge, opens <code>about:debugging#/runtime/this-firefox</code>, opens the bundled <code>firefox/</code> folder, and copies its path.</li>
                  <li>Click <strong>Load Temporary Add-on…</strong> and pick <code>manifest.json</code> inside that folder.</li>
                </ol>
              )}
              <div className="inline-actions">
                <button
                  className="primary compact"
                  type="button"
                  disabled={busy || working}
                  onClick={() => void handleInstallExtension(primaryFirefox.id)}
                >
                  <IconDownload size={14} />
                  <span>{installingBrowser === primaryFirefox.id ? 'Opening…' : `Install in ${primaryFirefox.name}`}</span>
                </button>
                <button
                  className="secondary compact"
                  type="button"
                  disabled={busy || working}
                  onClick={() => void handleOpenExtensionFolder('firefox')}
                >
                  <IconFolder size={14} />
                  <span>Open Firefox folder</span>
                </button>
                <button className="ghost compact" type="button" onClick={() => void copyText(firefoxId, 'Firefox add-on ID')}>
                  <IconCopy size={14} />
                  <span>Copy add-on ID ({firefoxId})</span>
                </button>
              </div>
            </div>
          </div>

          {browserConnection && (
            <div className="custom-id-box">
              <label htmlFor="custom-chrome-id">Loaded an unpacked Chromium extension with a different ID?</label>
              <div className="custom-id-row">
                <input
                  id="custom-chrome-id"
                  type="text"
                  value={customIdInput}
                  placeholder="Paste 32-letter extension ID from chrome://extensions"
                  onChange={event => setCustomIdInput(event.target.value)}
                />
                <button
                  className="secondary compact"
                  type="button"
                  disabled={busy || working || !customIdInput.trim()}
                  onClick={() => void handleAddCustomChromeId()}
                >
                  <IconPlus size={14} />
                  <span>Authorize ID</span>
                </button>
              </div>
              {customOrigins.length > 0 && (
                <div className="chip-row">
                  {customOrigins.map(origin => (
                    <span className="id-chip" key={origin}>
                      <code>{origin.replace('chrome-extension://', '').replace(/\/$/, '')}</code>
                      <button
                        type="button"
                        className="icon-clear"
                        aria-label={`Remove authorized extension ID ${origin}`}
                        onClick={() => void handleRemoveCustomChromeId(origin)}
                      >
                        <IconX size={13} />
                      </button>
                    </span>
                  ))}
                </div>
              )}
            </div>
          )}
        </div>

        {/* Step 3: Live handshake verification */}
        <div className="wizard-step">
          <div className="step-header">
            <span className={`step-badge ${handshakeLive ? 'done' : ''}`}>
              {handshakeLive ? <IconCheck size={13} /> : '3'}
            </span>
            <div>
              <h3>Verify live connection</h3>
              <p className="helper">
                {handshakeLive
                  ? 'Your browser extension successfully talked to VidGrab in this session. Detected videos and Bearer/cookie headers are ready.'
                  : 'Click the VidGrab icon in your browser toolbar once. The status badge at the top of this page turns green automatically.'}
              </p>
            </div>
          </div>
        </div>

        {wizardMessage && <p className="announcement" role="status">{wizardMessage}</p>}
        {wizardError && <p className="error" role="alert">{wizardError}</p>}
      </section>

      {application?.kind !== 'windows' && (
        <details className="browser-setup panel" open={hasFlatpakFirefox}>
          <summary>Firefox Flatpak setup{hasFlatpakFirefox ? ' (detected on this system)' : ''}</summary>
          <p>Firefox Flatpak needs one browser preference enabled so the desktop WebExtensions portal can launch VidGrab:</p>
          <ol className="clean-steps">
            <li>Register the browser connection above while VidGrab is open at its permanent location.</li>
            <li>
              In Firefox, open <code>about:config</code> and search for{' '}
              <code className="portal-preference">widget.use-xdg-desktop-portal.native-messaging</code>
            </li>
            <li>Set the existing <strong>Number</strong> value to <code>1</code>, save it, then <strong>Fully quit Firefox</strong> and reopen it.</li>
            <li>After restarting Firefox, load the installed or temporary VidGrab add-on, click its toolbar icon with Firefox visible, and choose <strong>Allow</strong> on the desktop prompt.</li>
          </ol>
        </details>
      )}

      <details className="application-setup panel">
        <summary>Install and remove VidGrab</summary>
        {application?.kind === 'appimage' ? (
          <>
            <p className="installation-status" role="status">
              {application.installed ? 'Installed in Applications' : 'Running from an AppImage file'}
            </p>
            {application.installed ? (
              <>
                <p>Open <strong>VidGrab</strong> from Applications. The installed copy stays in its own folder.</p>
                <p className="installation-path"><code>{application.app}</code></p>
                <p>
                  Removing the installed copy disconnects browser access and quits VidGrab. Your history and saved files are kept.
                </p>
                <button
                  className="secondary critical"
                  type="button"
                  onClick={onConfirmRemoval}
                  disabled={busy || activeDownloads}
                >
                  Remove installed copy…
                </button>
              </>
            ) : (
              <>
                <p>Install a copy and an Applications shortcut for this user. You can keep using this window while the copy is installed.</p>
                <button className="secondary" type="button" onClick={() => void onInstallAppImage()} disabled={busy}>
                  Install AppImage
                </button>
                <p>To remove a portable AppImage, quit VidGrab and move the downloaded file to Trash in Files.</p>
              </>
            )}
          </>
        ) : application?.kind === 'deb' ? (
          <>
            <p className="installation-status">Installed as an Ubuntu package</p>
            <p>
              Prepare for removal here, then use <strong>Manage</strong> in App Center to uninstall <strong>VidGrab</strong>. Browser access is disconnected before the app quits; your history and saved files are kept.
            </p>
            <div className="connection-actions">
              <button className="secondary" type="button" onClick={() => void onOpenSoftwareManager()} disabled={busy}>
                Open App Center
              </button>
              <button
                className="secondary critical"
                type="button"
                onClick={onConfirmRemoval}
                disabled={busy || activeDownloads}
              >
                Prepare to remove…
              </button>
            </div>
          </>
        ) : application?.kind === 'windows' ? (
          <>
            <p className="installation-status">
              {application.installed ? 'Installed for this Windows user' : 'Running from a Windows folder'}
            </p>
            <p>
              Prepare for removal here, then uninstall <strong>VidGrab</strong> in <strong>Settings → Apps → Installed apps</strong>. Your history and saved files are kept.
            </p>
            <div className="connection-actions">
              <button className="secondary" type="button" onClick={() => void onOpenSoftwareManager()} disabled={busy}>
                Open Installed apps
              </button>
              <button
                className="secondary critical"
                type="button"
                onClick={onConfirmRemoval}
                disabled={busy || activeDownloads}
              >
                Prepare to remove…
              </button>
            </div>
          </>
        ) : (
          <p className="helper">{applicationError || 'Installation controls are available in packaged builds.'}</p>
        )}
        {activeDownloads && application?.installed && (
          <p className="helper">Finish active downloads before removing VidGrab.</p>
        )}
      </details>
    </div>
  );
}
