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
  pickAndInstallFirefoxXpiNative,
  revealExtensionFolderNative,
  uninstallBrowserExtensionNative,
} from '../protocol';
import { IconCheck, IconCopy, IconDownload, IconFolder, IconGlobe, IconPlus, IconTrash, IconX } from './Icons';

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

const FALLBACK_CHROMIUM: BrowserTargetStatus[] = [
  { id: 'chrome', name: 'Google Chrome', family: 'chromium', installed: false, state: 'missing', manifest_path: '' },
  { id: 'brave', name: 'Brave Browser', family: 'chromium', installed: false, state: 'missing', manifest_path: '' },
  { id: 'edge', name: 'Microsoft Edge', family: 'chromium', installed: false, state: 'missing', manifest_path: '' },
  { id: 'vivaldi', name: 'Vivaldi', family: 'chromium', installed: false, state: 'missing', manifest_path: '' },
  { id: 'chromium', name: 'Chromium', family: 'chromium', installed: false, state: 'missing', manifest_path: '' },
  { id: 'opera', name: 'Opera', family: 'chromium', installed: false, state: 'missing', manifest_path: '' },
];

const FALLBACK_FIREFOX: BrowserTargetStatus[] = [
  { id: 'firefox', name: 'Mozilla Firefox', family: 'firefox', installed: false, state: 'missing', manifest_path: '' },
  { id: 'zen', name: 'Zen Browser', family: 'firefox', installed: false, state: 'missing', manifest_path: '' },
  { id: 'librewolf', name: 'LibreWolf', family: 'firefox', installed: false, state: 'missing', manifest_path: '' },
  { id: 'floorp', name: 'Floorp', family: 'firefox', installed: false, state: 'missing', manifest_path: '' },
  { id: 'waterfox', name: 'Waterfox', family: 'firefox', installed: false, state: 'missing', manifest_path: '' },
];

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
  const [selectedChromiumId, setSelectedChromiumId] = useState<string>('');
  const [selectedFirefoxId, setSelectedFirefoxId] = useState<string>('');
  const [selectedProfiles, setSelectedProfiles] = useState<Record<string, string>>({});
  const [showUndetected, setShowUndetected] = useState(false);
  const [customIdInput, setCustomIdInput] = useState('');
  const [wizardMessage, setWizardMessage] = useState('');
  const [wizardError, setWizardError] = useState('');
  const [working, setWorking] = useState(false);
  const [installingTarget, setInstallingTarget] = useState<string | null>(null);

  const browsers: BrowserTargetStatus[] = browserConnection?.browsers?.length
    ? browserConnection.browsers
    : detectedFallback;

  const chromiumBrowsers = browsers.filter(b => b.family === 'chromium').length
    ? browsers.filter(b => b.family === 'chromium')
    : FALLBACK_CHROMIUM;
  const firefoxBrowsers = browsers.filter(b => b.family === 'firefox').length
    ? browsers.filter(b => b.family === 'firefox')
    : FALLBACK_FIREFOX;

  useEffect(() => {
    if (browserConnection?.browsers?.length) {
      setSelectedIds(prev => (
        prev.length
          ? prev
          : browserConnection.browsers!
              .filter(b => b.installed || b.state === 'registered')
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

  const chosenChromium = chromiumBrowsers.find(b => b.id === selectedChromiumId)
    || chromiumBrowsers.find(b => b.installed)
    || chromiumBrowsers[0];
  const chosenFirefox = firefoxBrowsers.find(b => b.id === selectedFirefoxId)
    || firefoxBrowsers.find(b => b.installed)
    || firefoxBrowsers[0];

  const installedBrowsers = browsers.filter(b => b.installed);
  const undetectedBrowsers = browsers.filter(b => !b.installed);
  const visibleBrowsers = (installedBrowsers.length > 0 && !showUndetected)
    ? installedBrowsers
    : browsers;
  const hasSignedFirefox = Boolean(extensionAssets?.firefox_signed_xpi || extensionAssets?.firefox_amo_url);
  const oneClickEligibleIds = selectedIds.filter(id => {
    const target = installedBrowsers.find(b => b.id === id);
    return Boolean(target && (target.family === 'chromium' || hasSignedFirefox));
  });

  const registered = Boolean(
    browserConnection?.enabled
    && browserConnection.bridge_ready
    && browserConnection.chrome === 'registered'
    && browserConnection.firefox === 'registered',
  );

  const chromeOrigin = browserConnection?.chrome_origin || 'chrome-extension://ikjpekhbbaehdhigakbahlhafaojbjpm/';
  const chromeId = extensionAssets?.crx_extension_id
    || extensionAssets?.chrome_store_id
    || chromeOrigin.replace(/^chrome-extension:\/\//, '').replace(/\/$/, '');
  const firefoxId = browserConnection?.firefox_id || 'vidgrab@azaz.local';
  const customOrigins = browserConnection?.custom_chrome_origins || [];
  const hasFlatpakFirefox = browsers.some(b => b.id === 'firefox_flatpak' && b.installed);
  const handshakeLive = Boolean(lastBrowserHandshake);

  function profileFor(browser: BrowserTargetStatus): string | undefined {
    const explicit = selectedProfiles[browser.id];
    if (explicit) return explicit;
    return browser.profiles?.[0]?.id;
  }

  async function copyText(text: string, label: string) {
    try {
      await navigator.clipboard.writeText(text);
      setWizardMessage(`Copied ${label}.`);
      setWizardError('');
    } catch {
      setWizardError(`Could not copy ${label} automatically.`);
    }
  }

  async function handleOpenExtensionFolder(family?: 'chromium' | 'firefox' | 'firefox_zip') {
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

  async function handlePickSignedFirefoxXpi(browserIds: string[], labelKey = 'firefox-xpi') {
    setInstallingTarget(labelKey);
    setWorking(true);
    setWizardError('');
    setWizardMessage('');
    try {
      const result = await pickAndInstallFirefoxXpiNative(browserIds);
      if (!result) return;
      if (result.browser_connection) {
        onUpdateBrowserConnection?.(result.browser_connection);
      }
      setWizardMessage(result.plan.message);
    } catch (reason) {
      setWizardError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setInstallingTarget(null);
      setWorking(false);
    }
  }

  async function handleInstallExtension(
    browserIds: string[],
    options?: { profileDir?: string; manual?: boolean; labelKey?: string },
  ) {
    if (!browserIds.length) return;
    setInstallingTarget(options?.labelKey || browserIds.join(','));
    setWorking(true);
    setWizardError('');
    setWizardMessage('');
    try {
      const result = await installBrowserExtensionNative({
        browserIds,
        profileDir: options?.profileDir,
        manual: options?.manual,
      });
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
      setInstallingTarget(null);
      setWorking(false);
    }
  }

  async function handleUninstallExtension(browserIds: string[]) {
    if (!browserIds.length) return;
    setInstallingTarget(`remove:${browserIds.join(',')}`);
    setWorking(true);
    setWizardError('');
    setWizardMessage('');
    try {
      const result = await uninstallBrowserExtensionNative(browserIds);
      if (result.browser_connection) {
        onUpdateBrowserConnection?.(result.browser_connection);
      }
      setWizardMessage(result.plan.message);
    } catch (reason) {
      setWizardError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setInstallingTarget(null);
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
          Select any detected browser (native or Flatpak) and click <strong>1-Click Install</strong> to register the native bridge and install the VidGrab extension across all profiles.
        </p>

        {/* Step 1: Detected browsers (native + Flatpak) with 1-click install, profile selector & bridge registration */}
        <div className="wizard-step">
          <div className="step-header">
            <span className={`step-badge ${registered ? 'done' : ''}`}>
              {registered ? <IconCheck size={13} /> : '1'}
            </span>
            <div>
              <h3>Detected browsers &amp; 1-click install</h3>
              <p className="helper">
                1-Click Install requests administrator permission (sudo / UAC) once to install VidGrab’s extension policy and native bridge cleanly for your chosen browsers.
              </p>
            </div>
          </div>

          {browserConnection ? (
            <>
              {browsers.length > 0 ? (
                <>
                  <div className="browser-grid" role="list" aria-label="Detected browsers">
                    {visibleBrowsers.map(item => {
                      const checked = selectedIds.includes(item.id);
                      const hasProfiles = Boolean(item.profiles && item.profiles.length > 1);
                      const chosenProfile = profileFor(item);
                      const isUnsignedFirefox = item.family === 'firefox' && !hasSignedFirefox;
                      return (
                        <div className={`browser-row ${item.installed ? 'is-installed' : ''}`} key={item.id} role="listitem">
                          <div className="browser-row-main">
                            <div className="browser-row-title">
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
                              {item.sandboxed && <span className="tag tag-muted">Flatpak</span>}
                            </div>
                            <div className="browser-row-meta">
                              {!item.installed && <span className="tag tag-muted">Not installed</span>}
                              <span className={`tag ${item.state === 'registered' ? 'tag-accent' : item.state === 'conflict' ? 'tag-error' : 'tag-muted'}`}>
                                {item.state === 'registered' ? 'Bridge ready' : BROWSER_STATES[item.state]}
                              </span>
                              {item.extension_installed && (
                                <span className="tag tag-success">Extension active</span>
                              )}
                              {item.installed && isUnsignedFirefox && !item.extension_installed && (
                                <span className="tag tag-warning">Needs signed .xpi</span>
                              )}
                            </div>
                          </div>
                          {item.installed && (
                            <div className="browser-row-actions">
                              {hasProfiles && (
                                <select
                                  className="profile-select"
                                  aria-label={`Profile for ${item.name}`}
                                  value={chosenProfile || ''}
                                  disabled={busy || working}
                                  onChange={event => {
                                    const val = event.target.value;
                                    setSelectedProfiles(prev => ({ ...prev, [item.id]: val }));
                                  }}
                                >
                                  {item.profiles!.map(p => (
                                    <option key={p.id} value={p.id}>
                                      {p.name}{p.name !== p.id ? ` (${p.id})` : ''}
                                    </option>
                                  ))}
                                </select>
                              )}
                              {isUnsignedFirefox ? (
                                <>
                                  <button
                                    className="primary compact"
                                    type="button"
                                    disabled={busy || working}
                                    data-install-browser={item.id}
                                    onClick={() => void handlePickSignedFirefoxXpi([item.id], `xpi:${item.id}`)}
                                  >
                                    <IconDownload size={13} />
                                    <span>{installingTarget === `xpi:${item.id}` ? 'Installing…' : 'Install .xpi…'}</span>
                                  </button>
                                  <button
                                    className="ghost compact"
                                    type="button"
                                    disabled={busy || working}
                                    data-manual-browser={item.id}
                                    onClick={() => void handleInstallExtension([item.id], {
                                      manual: true,
                                      labelKey: `manual:${item.id}`,
                                    })}
                                  >
                                    <span>{installingTarget === `manual:${item.id}` ? 'Opening…' : 'Temp load'}</span>
                                  </button>
                                </>
                              ) : (
                                <>
                                  <button
                                    className="primary compact"
                                    type="button"
                                    disabled={busy || working}
                                    data-install-browser={item.id}
                                    onClick={() => void handleInstallExtension([item.id], { profileDir: chosenProfile })}
                                  >
                                    <IconDownload size={13} />
                                    <span>
                                      {installingTarget === item.id
                                        ? 'Installing…'
                                        : item.extension_installed
                                        ? 'Reinstall'
                                        : '1-Click Install'}
                                    </span>
                                  </button>
                                  {item.extension_installed && (
                                    <button
                                      className="ghost compact"
                                      type="button"
                                      disabled={busy || working}
                                      data-uninstall-browser={item.id}
                                      onClick={() => void handleUninstallExtension([item.id])}
                                    >
                                      <IconTrash size={13} />
                                      <span>Remove</span>
                                    </button>
                                  )}
                                  <button
                                    className="ghost compact"
                                    type="button"
                                    disabled={busy || working}
                                    data-manual-browser={item.id}
                                    onClick={() => void handleInstallExtension([item.id], {
                                      profileDir: chosenProfile,
                                      manual: true,
                                      labelKey: `manual:${item.id}`,
                                    })}
                                  >
                                    <span>Manual</span>
                                  </button>
                                </>
                              )}
                            </div>
                          )}
                        </div>
                      );
                    })}
                  </div>
                  {installedBrowsers.length > 0 && undetectedBrowsers.length > 0 && (
                    <div className="inline-actions">
                      <button
                        className="ghost compact"
                        type="button"
                        onClick={() => setShowUndetected(prev => !prev)}
                      >
                        {showUndetected
                          ? 'Hide undetected browsers'
                          : `Show ${undetectedBrowsers.length} other supported ${undetectedBrowsers.length === 1 ? 'browser' : 'browsers'}`}
                      </button>
                    </div>
                  )}
                </>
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
                {oneClickEligibleIds.length > 0 && (
                  <button
                    className="primary"
                    type="button"
                    disabled={busy || working}
                    data-install-selected="true"
                    onClick={() => void handleInstallExtension(oneClickEligibleIds, { labelKey: 'batch' })}
                  >
                    <IconDownload size={15} />
                    <span>
                      {installingTarget === 'batch'
                        ? 'Installing in selected browsers…'
                        : `1-Click Install in selected (${oneClickEligibleIds.length})`}
                    </span>
                  </button>
                )}
                {!registered && (
                  <button
                    className={oneClickEligibleIds.length > 0 ? 'secondary' : 'primary'}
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
                    Apply bridge to selected ({selectedIds.length})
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

        {/* Step 2: Explicit selector for ANY Chromium or Firefox browser + manual fallback */}
        <div className="wizard-step">
          <div className="step-header">
            <span className={`step-badge ${handshakeLive ? 'done' : ''}`}>
              {handshakeLive ? <IconCheck size={13} /> : '2'}
            </span>
            <div>
              <h3>Install in any specific browser</h3>
              <p className="helper">
                Pick any Chromium or Firefox browser (native or Flatpak). 1-Click Install uses system policies + VidGrab’s bundled signed CRX3 (asks sudo / UAC once) so you don’t need Developer Mode.
              </p>
            </div>
          </div>

          <div className="extension-install-columns">
            <div className="install-guide-col">
              <h4>Chromium browsers (Chrome, Brave, Edge, Vivaldi, Opera)</h4>
              <div className="browser-picker-stack">
                <label className="picker-label" htmlFor="chromium-browser-select">Target browser</label>
                <select
                  id="chromium-browser-select"
                  value={chosenChromium.id}
                  disabled={busy || working}
                  onChange={event => setSelectedChromiumId(event.target.value)}
                >
                  {chromiumBrowsers.map(b => (
                    <option key={b.id} value={b.id}>
                      {b.name}{b.installed ? ' • Installed' : ''}
                    </option>
                  ))}
                </select>
                {chosenChromium.profiles && chosenChromium.profiles.length > 0 && (
                  <>
                    <label className="picker-label" htmlFor="chromium-profile-select">Browser profile (for manual launch)</label>
                    <select
                      id="chromium-profile-select"
                      value={profileFor(chosenChromium) || ''}
                      disabled={busy || working}
                      onChange={event => {
                        const val = event.target.value;
                        setSelectedProfiles(prev => ({ ...prev, [chosenChromium.id]: val }));
                      }}
                    >
                      {chosenChromium.profiles.map(p => (
                        <option key={p.id} value={p.id}>
                          {p.name}{p.name !== p.id ? ` (${p.id})` : ''}{p.is_last_used ? ' • Last used' : ''}
                        </option>
                      ))}
                    </select>
                  </>
                )}
              </div>
              <ol className="clean-steps">
                <li>Click <strong>1-Click Install</strong> below and approve the system sudo / UAC prompt once — works across all profiles with no Developer Mode.</li>
                <li>Restart <strong>{chosenChromium.name}</strong> while VidGrab is open (or use <strong>Manual / Load unpacked</strong> to load the bundled <code>chromium/</code> folder without admin rights).</li>
              </ol>
              <div className="inline-actions">
                <button
                  className="primary compact"
                  type="button"
                  disabled={busy || working}
                  data-picker-install-chromium="true"
                  onClick={() => void handleInstallExtension([chosenChromium.id], {
                    profileDir: profileFor(chosenChromium),
                    labelKey: 'picker:chromium',
                  })}
                >
                  <IconDownload size={14} />
                  <span>
                    {installingTarget === 'picker:chromium'
                      ? 'Installing…'
                      : `1-Click Install in ${chosenChromium.name}`}
                  </span>
                </button>
                <button
                  className="secondary compact"
                  type="button"
                  disabled={busy || working}
                  onClick={() => void handleInstallExtension([chosenChromium.id], {
                    profileDir: profileFor(chosenChromium),
                    manual: true,
                    labelKey: 'picker:chromium-manual',
                  })}
                >
                  <span>Manual / Load unpacked</span>
                </button>
                <button
                  className="ghost compact"
                  type="button"
                  disabled={busy || working}
                  onClick={() => void handleOpenExtensionFolder('chromium')}
                >
                  <IconFolder size={14} />
                  <span>Open folder</span>
                </button>
                <button className="ghost compact" type="button" onClick={() => void copyText(chromeId, 'Chromium extension ID')}>
                  <IconCopy size={14} />
                  <span>Copy ID</span>
                </button>
              </div>
            </div>

            <div className="install-guide-col">
              <h4>Firefox browsers (Firefox, Zen, LibreWolf, Floorp, Waterfox)</h4>
              <div className="browser-picker-stack">
                <label className="picker-label" htmlFor="firefox-browser-select">Target browser</label>
                <select
                  id="firefox-browser-select"
                  value={chosenFirefox.id}
                  disabled={busy || working}
                  onChange={event => setSelectedFirefoxId(event.target.value)}
                >
                  {firefoxBrowsers.map(b => (
                    <option key={b.id} value={b.id}>
                      {b.name}{b.installed ? ' • Installed' : ''}
                    </option>
                  ))}
                </select>
              </div>
              {hasSignedFirefox ? (
                <ol className="clean-steps">
                  <li>Click <strong>1-Click Install</strong> below — VidGrab installs the Mozilla-signed add-on via browser policy and sideloading.</li>
                  <li>Restart <strong>{chosenFirefox.name}</strong> and VidGrab appears automatically.</li>
                </ol>
              ) : (
                <ol className="clean-steps">
                  <li><strong>Permanent 1-Click:</strong> Release Firefox blocks unsigned add-ons. Sign the bundled <code>vidgrab-firefox-extension.zip</code> for free on <code>addons.mozilla.org</code> (Self-distributed / Unlisted), then click <strong>Install signed .xpi…</strong> below.</li>
                  <li><strong>Quick session test:</strong> Click <strong>Load Temporary Add-on</strong> to open <code>about:debugging</code> and select <code>manifest.json</code> from the bundled <code>firefox/</code> folder.</li>
                </ol>
              )}
              <div className="inline-actions">
                {hasSignedFirefox ? (
                  <button
                    className="primary compact"
                    type="button"
                    disabled={busy || working}
                    data-picker-install-firefox="true"
                    onClick={() => void handleInstallExtension([chosenFirefox.id], { labelKey: 'picker:firefox' })}
                  >
                    <IconDownload size={14} />
                    <span>
                      {installingTarget === 'picker:firefox'
                        ? 'Installing…'
                        : `1-Click Install in ${chosenFirefox.name}`}
                    </span>
                  </button>
                ) : (
                  <>
                    <button
                      className="primary compact"
                      type="button"
                      disabled={busy || working}
                      data-picker-install-firefox="true"
                      onClick={() => void handlePickSignedFirefoxXpi([chosenFirefox.id], 'picker:firefox-xpi')}
                    >
                      <IconDownload size={14} />
                      <span>
                        {installingTarget === 'picker:firefox-xpi' ? 'Installing…' : 'Install signed .xpi…'}
                      </span>
                    </button>
                    <button
                      className="secondary compact"
                      type="button"
                      disabled={busy || working}
                      onClick={() => void handleInstallExtension([chosenFirefox.id], {
                        manual: true,
                        labelKey: 'picker:firefox',
                      })}
                    >
                      <span>{installingTarget === 'picker:firefox' ? 'Opening…' : 'Load Temporary Add-on'}</span>
                    </button>
                  </>
                )}
                <button
                  className="ghost compact"
                  type="button"
                  disabled={busy || working}
                  onClick={() => void handleOpenExtensionFolder('firefox_zip')}
                >
                  <IconFolder size={14} />
                  <span>Open .zip folder</span>
                </button>
                <button className="ghost compact" type="button" onClick={() => void copyText(firefoxId, 'Firefox add-on ID')}>
                  <IconCopy size={14} />
                  <span>Copy ID</span>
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
