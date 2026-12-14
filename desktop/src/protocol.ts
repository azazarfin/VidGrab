import { invoke } from '@tauri-apps/api/core';
import { createClient, createSession } from '../../packages/protocol/generated/client';
import type {
  Capabilities,
  ComponentCheck,
  Counts,
  DiagnosticsSnapshot,
  SettingsPatch,
} from '../../packages/protocol/generated/client';

export const companionControl = createClient(request => invoke('protocol_request', { request }));
export const companionSession = createSession(companionControl, () => crypto.randomUUID());

export interface ApplicationStatus {
  kind: 'deb' | 'appimage' | 'windows';
  installed: boolean;
  app: string;
  shortcut?: string;
}

export interface BrowserProfile {
  id: string;
  name: string;
  is_last_used: boolean;
}

export interface BrowserTargetStatus {
  id: string;
  name: string;
  family: 'chromium' | 'firefox' | string;
  installed: boolean;
  state: 'missing' | 'registered' | 'conflict';
  manifest_path: string;
  sandboxed?: string | null;
  flatpak_id?: string | null;
  profiles?: BrowserProfile[];
  extension_installed?: boolean;
}

export interface BrowserConnection {
  enabled: boolean;
  bridge_ready: boolean;
  chrome: 'missing' | 'registered' | 'conflict';
  firefox: 'missing' | 'registered' | 'conflict';
  browsers?: BrowserTargetStatus[];
  chrome_origin?: string;
  firefox_id?: string;
  custom_chrome_origins?: string[];
}

export interface UpdateLastCheck {
  checked_at: number;
  status: 'up_to_date' | 'update_available' | 'offline' | 'error';
  available_version?: string | null;
  channel: string;
  notes?: string | null;
  message?: string | null;
}

export interface UpdateBackupSummary {
  id: string;
  reason: string;
  version: string;
  created_at: number;
  files_count: number;
}

export interface UpdateStatus {
  app_version: string;
  engine_bundle_version: string;
  protocol_version: number;
  platform: string;
  channel: string;
  rollback_available: boolean;
  previous_version?: string;
  pending_update?: {
    version: string;
    channel: string;
    sha256: string;
    notices_sha256: string;
    notes?: string | null;
  } | null;
  rollback_notice?: string | null;
  last_check?: UpdateLastCheck | null;
  backups_count?: number;
  backups?: UpdateBackupSummary[];
  error?: string;
}

export interface LegacyConfigImport {
  source_path: string;
  patch: SettingsPatch;
  imported_keys: string[];
  skipped_keys: string[];
  warnings: string[];
}

export interface ExtensionAssetsInfo {
  root: string;
  chromium_dir: string;
  firefox_dir?: string | null;
  firefox_zip?: string | null;
  firefox_signed_xpi?: string | null;
  crx_path?: string | null;
  crx_extension_id?: string | null;
  crx_version?: string | null;
  chrome_store_id?: string | null;
  edge_store_id?: string | null;
  firefox_amo_url?: string | null;
}

export interface ExtensionInstallPlan {
  browser_id: string;
  browser_name: string;
  family: 'chromium' | 'firefox' | string;
  mode: 'elevated_system_install' | 'elevated_uninstall' | 'store_external' | 'firefox_signed_xpi' | 'firefox_amo' | 'unpacked_guided' | string;
  elevated?: boolean;
  registered_external: boolean;
  browser_launched: boolean;
  folder_path?: string | null;
  extensions_url: string;
  store_url?: string | null;
  applied_browsers?: string[];
  message: string;
}

export interface ExtensionInstallResult {
  plan: ExtensionInstallPlan;
  folder_opened: boolean;
  browser_connection?: BrowserConnection | null;
  bridge_error?: string | null;
}

export interface Snapshot {
  state: 'starting' | 'ready' | 'recovering' | 'failed';
  engine_mode?: 'rust-embedded' | 'external' | string;
  tray_available: boolean;
  downloads_active?: boolean;
  supervisor_pid?: number;
  engine_pid?: number | null;
  engine_generation?: number;
  last_browser_handshake?: number | null;
  app_version?: string;
  engine_bundle_version?: string;
  rollback_notice?: string | null;
  browser_connection?: BrowserConnection;
  browser_connection_error?: string;
  extension_assets?: ExtensionAssetsInfo;
  application?: ApplicationStatus;
  application_error?: string;
}

export interface DesktopPreferences {
  preferences_version: 1;
  start_at_login: boolean;
  close_to_tray: boolean;
  start_minimized: boolean;
  onboarding_completed: boolean;
  tray_available: boolean;
  packaged: boolean;
  autostart_state: 'missing' | 'registered' | 'conflict' | 'unavailable' | 'error';
  autostart_error?: string;
}

export interface DesktopPreferencesPatch {
  start_at_login?: boolean;
  close_to_tray?: boolean;
  start_minimized?: boolean;
  onboarding_completed?: boolean;
}

export interface UrlListImport {
  path: string;
  urls: string[];
  truncated: boolean;
}

export interface ManagedToolInfo {
  id: 'yt-dlp' | 'ffmpeg' | string;
  name: string;
  description: string;
  installed: boolean;
  managed: boolean;
  source: 'managed' | 'bundled' | 'system' | 'missing' | string;
  version?: string | null;
  path?: string | null;
  download_size_hint: string;
  license: string;
  supported_on_platform: boolean;
}

export interface ToolsStatusSnapshot {
  tools_dir: string;
  platform: string;
  tools: ManagedToolInfo[];
}

export interface ToolProgressEvent {
  tool: string;
  stage: 'resolving' | 'downloading' | 'verifying' | 'extracting' | 'ready' | 'error' | string;
  downloaded_bytes: number;
  total_bytes?: number | null;
  message: string;
}

export interface FullDiagnosticsReport {
  supervisor: Snapshot & { error?: string };
  engine: (DiagnosticsSnapshot & { error?: string }) | { error: string };
  desktop_preferences: DesktopPreferences;
  updates?: UpdateStatus;
  optional_tools?: ToolsStatusSnapshot;
  browser_connection?: BrowserConnection;
  browser_connection_error?: string;
  application?: ApplicationStatus;
  application_error?: string;
  engine_log_tail?: string[];
}

export type { Capabilities, ComponentCheck, Counts, DiagnosticsSnapshot };

export function getCompanionStatus(): Promise<Snapshot> {
  return invoke<Snapshot>('companion_status');
}

export function getDesktopPreferences(): Promise<DesktopPreferences> {
  return invoke<DesktopPreferences>('get_desktop_preferences');
}

export function setDesktopPreferences(preferences: DesktopPreferencesPatch): Promise<DesktopPreferences> {
  return invoke<DesktopPreferences>('set_desktop_preferences', { preferences });
}

export function restartEngine(): Promise<Snapshot> {
  return invoke<Snapshot>('restart_engine');
}

export function pickDownloadFolder(): Promise<string | null> {
  return invoke<string | null>('pick_download_folder');
}

export function pickUrlListFile(): Promise<UrlListImport | null> {
  return invoke<UrlListImport | null>('pick_url_list_file');
}

export function pickAndImportLegacyConfig(): Promise<LegacyConfigImport | null> {
  return invoke<LegacyConfigImport | null>('pick_and_import_legacy_config');
}

export function getUpdateStatus(): Promise<UpdateStatus> {
  return invoke<UpdateStatus>('update_status');
}

export function checkForUpdates(url?: string, channel?: string): Promise<UpdateStatus> {
  return invoke<UpdateStatus>('check_for_updates', { url, channel });
}

export function applyUpdate(url?: string, channel?: string): Promise<UpdateStatus> {
  return invoke<UpdateStatus>('apply_update', { url, channel });
}

export function rollbackUpdate(): Promise<UpdateStatus> {
  return invoke<UpdateStatus>('rollback_update');
}

export function revealDownload(jobId: string): Promise<void> {
  return invoke<void>('reveal_download', { jobId });
}

export function openDownload(jobId: string): Promise<void> {
  return invoke<void>('open_download', { jobId });
}

export function getDiagnosticsReport(): Promise<FullDiagnosticsReport> {
  return invoke<FullDiagnosticsReport>('diagnostics_report');
}

export function exportDiagnosticsFile(): Promise<string | null> {
  return invoke<string | null>('export_diagnostics_file');
}

export function getOptionalToolsStatus(): Promise<ToolsStatusSnapshot> {
  return invoke<ToolsStatusSnapshot>('tools_status');
}

export function installOptionalTool(tool: 'yt-dlp' | 'ffmpeg' | 'quickjs' | 'all'): Promise<ToolsStatusSnapshot> {
  return invoke<ToolsStatusSnapshot>('install_optional_tool', { tool });
}

export function removeOptionalTool(tool: 'yt-dlp' | 'ffmpeg' | 'quickjs'): Promise<ToolsStatusSnapshot> {
  return invoke<ToolsStatusSnapshot>('remove_optional_tool', { tool });
}

export function setBrowserConnectionNative(enabled: boolean): Promise<BrowserConnection> {
  return invoke<BrowserConnection>('set_browser_connection', { enabled });
}

export function connectSelectedBrowsersNative(
  browsers?: string[],
  customChromeIds?: string[],
): Promise<BrowserConnection> {
  return invoke<BrowserConnection>('connect_selected_browsers', {
    browsers: browsers ?? null,
    customChromeIds: customChromeIds ?? null,
  });
}

export function detectBrowsersNative(): Promise<{
  browsers: BrowserTargetStatus[];
  chrome_origin: string;
  firefox_id: string;
}> {
  return invoke('detect_browsers');
}

export function revealExtensionFolderNative(family?: 'chromium' | 'firefox' | 'firefox_zip'): Promise<string> {
  return invoke<string>('reveal_extension_folder', family ? { family } : {});
}

export function pickAndInstallFirefoxXpiNative(browserIds?: string[]): Promise<ExtensionInstallResult | null> {
  return invoke<ExtensionInstallResult | null>('pick_and_install_firefox_xpi', {
    browserIds: browserIds ?? null,
  });
}

export function installBrowserExtensionNative(options: {
  browserIds: string[];
  profileDir?: string;
  manual?: boolean;
}): Promise<ExtensionInstallResult> {
  return invoke<ExtensionInstallResult>('install_browser_extension', {
    browserId: options.browserIds[0] ?? null,
    browserIds: options.browserIds,
    profileDir: options.profileDir ?? null,
    manual: Boolean(options.manual),
  });
}

export function uninstallBrowserExtensionNative(browserIds: string[]): Promise<ExtensionInstallResult> {
  return invoke<ExtensionInstallResult>('uninstall_browser_extension', { browserIds });
}

export function openBrowserProfileNative(
  browserId: string,
  profileDir?: string,
  url?: string,
): Promise<boolean> {
  return invoke<boolean>('open_browser_profile', {
    browserId,
    profileDir: profileDir ?? null,
    url: url ?? null,
  });
}

export function installAppImageNative(): Promise<ApplicationStatus> {
  return invoke<ApplicationStatus>('install_appimage');
}

export function removeApplicationNative(): Promise<ApplicationStatus> {
  return invoke<ApplicationStatus>('remove_application');
}

export function openSoftwareManagerNative(): Promise<void> {
  return invoke<void>('open_software_manager');
}

export function quitCompanionNative(): Promise<void> {
  return invoke<void>('quit_companion');
}
