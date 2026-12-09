import { useCallback, useEffect, useMemo, useState } from "react";
import { api, type RemoteDeviceInfo, type RemoteSettings, type RemoteStatus } from "../../shared/api";
import { remoteStore, useRemoteStore } from "../../shared/store/remoteStore";
import { Button } from "../../shared/ui/Button";
import { Card } from "../../shared/ui/Card";
import { TextInput } from "../../shared/ui/FormControls";
import { Icon } from "../../shared/ui/Icon";
import { copyIcon, phoneRemoteIcon, refreshIcon } from "../../shared/ui/icons";
import { useMessage } from "../../shared/ui/message";
import { Select } from "../../shared/ui/Select";
import { Switch } from "../../shared/ui/Switch";
import { encodeQrCode, qrSvgPath } from "../../shared/utils/qrCode";
import styles from "./PhoneRemotePanel.module.scss";

const DEFAULT_SETTINGS: RemoteSettings = {
  enabled: false,
  port: 8789,
  custom_public_url: null,
  auto_approve_qr_pairing: true,
  local_relay_mode: true,
};

function normalizeBaseUrl(raw: string): string {
  const trimmed = raw.trim().replace(/\/+$/, "");
  if (trimmed.endsWith("/remote")) return trimmed.slice(0, -"/remote".length);
  return trimmed;
}

function buildRemoteBaseUrls(status: RemoteStatus | null): string[] {
  if (!status) return [];
  const seen = new Set<string>();
  const urls: string[] = [];
  const push = (raw: string | null | undefined) => {
    if (!raw?.trim()) return;
    const base = normalizeBaseUrl(raw);
    if (!base || seen.has(base)) return;
    seen.add(base);
    urls.push(base);
  };
  push(status.settings.custom_public_url);
  for (const lanUrl of status.lan_urls) push(lanUrl);
  return urls;
}

function buildPairUrl(baseUrl: string | null, code: string | null, fallbackPairUrl?: string | null): string | null {
  if (baseUrl && code) {
    return `${normalizeBaseUrl(baseUrl)}/remote/pair?code=${encodeURIComponent(code)}`;
  }
  return fallbackPairUrl ?? null;
}

function formatCountdown(expiresAtMs: number, nowMs: number): string {
  const remainingSec = Math.max(0, Math.floor((expiresAtMs - nowMs) / 1000));
  const minutes = Math.floor(remainingSec / 60);
  const seconds = remainingSec % 60;
  return `${minutes}:${String(seconds).padStart(2, "0")}`;
}

function formatTimestamp(ms: number | null): string {
  if (!ms) return "-";
  try {
    return new Date(ms).toLocaleString();
  } catch {
    return "-";
  }
}

function shortDeviceId(id: string): string {
  return id.length > 16 ? `${id.slice(0, 8)}...${id.slice(-6)}` : id;
}

async function copyText(text: string): Promise<void> {
  try {
    await api.copyCursorText(text);
    return;
  } catch {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text);
      return;
    }
    throw new Error(t("Unable to copy to clipboard"));
  }
}

function deviceStatusLabel(status: RemoteDeviceInfo["status"]): string {
  switch (status) {
    case "trusted": return t("Trusted");
    case "pending": return t("Pending approval");
    case "revoked": return t("Revoked");
    case "rejected": return t("Rejected");
  }
}

export function PhoneRemotePanel() {
  const { status, loading, saving, minting, deviceBusyId, error } = useRemoteStore();
  const message = useMessage();
  const [portDraft, setPortDraft] = useState("8789");
  const [publicUrlDraft, setPublicUrlDraft] = useState("");
  const [selectedBaseUrl, setSelectedBaseUrl] = useState("");
  const [launchingAgentsWindow, setLaunchingAgentsWindow] = useState(false);
  const [nowMs, setNowMs] = useState(() => Date.now());

  const settings = status?.settings ?? DEFAULT_SETTINGS;

  useEffect(() => {
    void remoteStore.refresh();
  }, []);

  useEffect(() => {
    if (!status?.settings.enabled) return;
    const poll = window.setInterval(() => {
      void remoteStore.refresh(true);
    }, 5000);
    return () => window.clearInterval(poll);
  }, [status?.settings.enabled]);

  useEffect(() => {
    if (!status?.pairing) return;
    setNowMs(Date.now());
    const tick = window.setInterval(() => setNowMs(Date.now()), 1000);
    return () => window.clearInterval(tick);
  }, [status?.pairing]);

  useEffect(() => {
    if (!status) return;
    setPortDraft(String(status.settings.port));
    setPublicUrlDraft(status.settings.custom_public_url ?? "");
  }, [status?.settings.port, status?.settings.custom_public_url]);

  const baseUrls = useMemo(() => buildRemoteBaseUrls(status), [status]);

  useEffect(() => {
    if (baseUrls.length === 0) {
      setSelectedBaseUrl("");
      return;
    }
    if (!selectedBaseUrl || !baseUrls.includes(selectedBaseUrl)) {
      setSelectedBaseUrl(baseUrls[0]);
    }
  }, [baseUrls, selectedBaseUrl]);

  const activePairUrl = useMemo(
    () => buildPairUrl(selectedBaseUrl || baseUrls[0] || null, status?.pairing?.code ?? null, status?.pairing?.pair_url),
    [baseUrls, selectedBaseUrl, status?.pairing?.code, status?.pairing?.pair_url],
  );

  const qrSvg = useMemo(() => {
    if (!activePairUrl) return null;
    try {
      const matrix = encodeQrCode(activePairUrl);
      const quietZone = 4;
      return {
        viewBox: `0 0 ${matrix.size + quietZone * 2} ${matrix.size + quietZone * 2}`,
        path: qrSvgPath(matrix, quietZone),
      };
    } catch {
      return null;
    }
  }, [activePairUrl]);

  const savePatch = useCallback(async (patch: Partial<RemoteSettings>) => {
    const current = remoteStore.getSnapshot().status?.settings ?? DEFAULT_SETTINGS;
    const next: RemoteSettings = { ...current, ...patch };
    const updated = await remoteStore.saveSettings(next);
    if (!updated) {
      message(remoteStore.getSnapshot().error || t("Unable to save remote control settings"));
      return false;
    }
    return true;
  }, [message]);

  const saveNetworkFields = useCallback(async () => {
    const parsedPort = Number(portDraft.trim());
    if (!Number.isInteger(parsedPort) || parsedPort < 1 || parsedPort > 65535) {
      message(t("Port must be an integer between 1 and 65535"));
      return;
    }
    const trimmedUrl = publicUrlDraft.trim();
    if (trimmedUrl && !/^https?:\/\/\S+$/i.test(trimmedUrl)) {
      message(t("Public URL must start with http:// or https://"));
      return;
    }
    const ok = await savePatch({
      port: parsedPort,
      custom_public_url: trimmedUrl ? normalizeBaseUrl(trimmedUrl) : null,
    });
    if (ok) message(t("Phone remote control settings saved"));
  }, [message, portDraft, publicUrlDraft, savePatch]);

  const networkFieldsDirty =
    portDraft.trim() !== String(settings.port)
    || publicUrlDraft.trim() !== (settings.custom_public_url ?? "");

  const handleRegenerateCode = useCallback(async () => {
    const ok = await remoteStore.mintPairCode();
    if (!ok) {
      message(remoteStore.getSnapshot().error || t("Unable to generate pairing code"));
    }
  }, [message]);

  const handleCopyLink = useCallback(async () => {
    if (!activePairUrl) return;
    try {
      await copyText(activePairUrl);
      message(t("Pairing link copied"));
    } catch (cause) {
      message(cause instanceof Error ? cause.message : String(cause));
    }
  }, [activePairUrl, message]);

  const handleRevokeDevice = useCallback(async (device: RemoteDeviceInfo) => {
    const ok = await remoteStore.revokeDevice(device.id);
    if (ok) message(t("Device revoked"));
    else message(remoteStore.getSnapshot().error || t("Unable to revoke device"));
  }, [message]);

  const handleApproveDevice = useCallback(async (device: RemoteDeviceInfo) => {
    const ok = await remoteStore.approveDevice(device.id);
    if (ok) message(t("Device approved"));
    else message(remoteStore.getSnapshot().error || t("Unable to approve device"));
  }, [message]);

  const handleRejectDevice = useCallback(async (device: RemoteDeviceInfo) => {
    const ok = await remoteStore.rejectDevice(device.id);
    if (ok) message(t("Device rejected"));
    else message(remoteStore.getSnapshot().error || t("Unable to reject device"));
  }, [message]);

  const handleOpenAgentsWindow = useCallback(async () => {
    setLaunchingAgentsWindow(true);
    try {
      const ok = await remoteStore.openCursorAgentsWindow();
      if (ok) {
        message(t("Opening Cursor Agents Window..."));
      } else {
        message(remoteStore.getSnapshot().error || t("Unable to open Cursor Agents Window"));
      }
    } finally {
      setLaunchingAgentsWindow(false);
    }
  }, [message]);

  const primaryLanUrl = status?.lan_urls[0] ?? (status?.listen_addr ? `http://${status.listen_addr}/remote/` : null);
  const pairExpired = status?.pairing ? status.pairing.expires_at_ms <= nowMs : false;
  const targets = status?.targets ?? [];
  const devices = status?.devices ?? [];
  const onlineTargetCount = targets.filter((target) => target.online).length;

  const statusPillState = status?.last_error
    ? "error"
    : status?.running
      ? "running"
      : "stopped";

  const statusPillText = status?.last_error
    ? t("Error")
    : status?.running
      ? (primaryLanUrl ? t("Running on {url}", { url: primaryLanUrl }) : t("Running"))
      : t("Stopped");

  const urlOptions = useMemo(() => baseUrls.map((url) => ({
    value: url,
    label: status?.settings.custom_public_url && normalizeBaseUrl(status.settings.custom_public_url) === url
      ? t("Custom URL ({url})", { url })
      : url,
  })), [baseUrls, status?.settings.custom_public_url]);

  return (
    <Card as="section" className={styles.panel} aria-label={t("Phone Remote Control")}>
      <header className={styles.header}>
        <div className={styles.headerMain}>
          <Icon icon={phoneRemoteIcon} size="1.15em" />
          <strong>{t("Phone Remote Control")}</strong>
          <span className={styles.statusPill} data-state={statusPillState}>
            <span className={styles.statusDot} />
            <span>{statusPillText}</span>
          </span>
        </div>
        <div className={styles.headerActions}>
          <Button
            size="small"
            disabled={loading || saving}
            onClick={() => void remoteStore.refresh()}
            aria-label={t("Refresh")}
            title={t("Refresh")}
          >
            <Icon icon={refreshIcon} size="1.05em" />
          </Button>
          <Switch
            checked={settings.enabled}
            disabled={saving || (loading && !status)}
            label={t("Enable Phone Remote Control")}
            onChange={(enabled) => void savePatch({ enabled })}
          />
        </div>
      </header>

      {(error || status?.last_error) && (
        <div className={styles.banner} data-tone="danger" role="alert">
          <span>{status?.last_error || error}</span>
        </div>
      )}

      <div className={styles.body}>
        <p className={styles.intro}>
          {t("Control Cursor agents from your phone on LAN or Tailscale. Starts an opt-in remote listener and activates Cursor's Remote Control features.")}
        </p>

        <div className={styles.topGrid}>
          {/* Configuration & Targets */}
          <div className={styles.subcard}>
            <div className={styles.subcardHeader}>
              <strong>{t("Connection & relay settings")}</strong>
            </div>

            <div className={styles.settingRow}>
              <div className={styles.settingCopy}>
                <strong>{t("Local Cursor Relay")}</strong>
                <small>{t("Works with BYOK models and any phone without requiring Cursor cloud relay.")}</small>
              </div>
              <Switch
                checked={settings.local_relay_mode}
                disabled={saving || !status}
                label={t("Local Cursor Relay")}
                onChange={(local_relay_mode) => void savePatch({ local_relay_mode })}
              />
            </div>

            <div className={styles.settingRow}>
              <div className={styles.settingCopy}>
                <strong>{t("Auto-approve QR pairing")}</strong>
                <small>{t("Trust phones that scan a fresh pairing QR code immediately instead of asking in Cursor Desktop.")}</small>
              </div>
              <Switch
                checked={settings.auto_approve_qr_pairing}
                disabled={saving || !status}
                label={t("Auto-approve QR pairing")}
                onChange={(auto_approve_qr_pairing) => void savePatch({ auto_approve_qr_pairing })}
              />
            </div>

            <div className={styles.fieldRow}>
              <div className={styles.fieldGroup}>
                <label htmlFor="remote-control-port">{t("Remote port")}</label>
                <TextInput
                  id="remote-control-port"
                  type="number"
                  min={1}
                  max={65535}
                  step={1}
                  value={portDraft}
                  disabled={saving || !status}
                  onChange={(event) => setPortDraft(event.target.value)}
                  onKeyDown={(event) => { if (event.key === "Enter") void saveNetworkFields(); }}
                />
              </div>
              <div className={styles.fieldGroup}>
                <label htmlFor="remote-public-url">{t("Custom public URL (optional)")}</label>
                <TextInput
                  id="remote-public-url"
                  type="url"
                  value={publicUrlDraft}
                  placeholder="https://my-pc.tailnet.ts.net"
                  disabled={saving || !status}
                  onChange={(event) => setPublicUrlDraft(event.target.value)}
                  onKeyDown={(event) => { if (event.key === "Enter") void saveNetworkFields(); }}
                />
              </div>
            </div>

            {networkFieldsDirty && (
              <div className={styles.fieldActions}>
                <Button
                  size="small"
                  disabled={saving}
                  onClick={() => {
                    setPortDraft(String(settings.port));
                    setPublicUrlDraft(settings.custom_public_url ?? "");
                  }}
                >
                  {t("Cancel")}
                </Button>
                <Button
                  variant="primary"
                  size="small"
                  disabled={saving}
                  onClick={() => void saveNetworkFields()}
                >
                  {saving ? t("Saving...") : t("Save")}
                </Button>
              </div>
            )}

            <div className={styles.subcardHeader}>
              <strong>{t("Connected Cursor desktops")}</strong>
              <span className={styles.statusPill} data-state={onlineTargetCount > 0 ? "online" : "stopped"}>
                <span className={styles.statusDot} />
                <span>{t("{count} online", { count: onlineTargetCount })}</span>
              </span>
            </div>

            {targets.length > 0 ? (
              <div className={styles.targetList}>
                {targets.map((target) => (
                  <div className={styles.targetRow} key={target.target_id}>
                    <div className={styles.targetInfo}>
                      <strong>{target.display_name || target.target_id}</strong>
                      <span title={target.target_id}>{target.target_id}</span>
                    </div>
                    <div className={styles.targetMeta}>
                      {target.agent_host_version && (
                        <span className={styles.versionTag}>v{target.agent_host_version}</span>
                      )}
                      <span className={styles.statusPill} data-state={target.online ? "online" : "stopped"}>
                        <span className={styles.statusDot} />
                        <span>{target.online ? t("Online") : t("Offline")}</span>
                      </span>
                    </div>
                  </div>
                ))}
              </div>
            ) : (
              <div className={styles.targetEmpty}>
                <p className={styles.hint}>
                  {t("Cursor Remote Control runs inside Cursor's Agents Window (not the classic editor window). Open Cursor's Agents Window and enable Remote Control in its Settings -> Remote Control.")}
                </p>
                <div className={styles.targetActions}>
                  <Button
                    size="small"
                    disabled={launchingAgentsWindow}
                    onClick={() => void handleOpenAgentsWindow()}
                  >
                    {launchingAgentsWindow ? t("Opening...") : t("Open Cursor Agents Window")}
                  </Button>
                </div>
              </div>
            )}
          </div>

          {/* QR Code & Pairing Card */}
          <div className={styles.subcard}>
            <div className={styles.subcardHeader}>
              <strong>{t("Pair a phone")}</strong>
              <Button
                size="small"
                disabled={!settings.enabled || !status?.running || minting || saving}
                onClick={() => void handleRegenerateCode()}
              >
                {minting ? t("Generating...") : t("Regenerate code")}
              </Button>
            </div>

            {settings.enabled && status?.running ? (
              <div className={styles.qrLayout}>
                <div className={styles.qrFrame} aria-label={t("Pairing QR code")}>
                  {qrSvg ? (
                    <svg viewBox={qrSvg.viewBox} role="img" aria-label={t("Scan with your phone camera to pair")}>
                      <rect width="100%" height="100%" fill="#ffffff" />
                      <path d={qrSvg.path} fill="#111111" />
                    </svg>
                  ) : (
                    <span className={styles.qrPlaceholder}>
                      {t("Generate a pairing code to display a QR code.")}
                    </span>
                  )}
                </div>

                <div className={styles.qrDetails}>
                  {urlOptions.length > 1 && (
                    <div className={styles.fieldGroup}>
                      <label>{t("Network address")}</label>
                      <Select
                        value={selectedBaseUrl}
                        options={urlOptions}
                        ariaLabel={t("Network address")}
                        onChange={setSelectedBaseUrl}
                      />
                    </div>
                  )}

                  <div className={styles.pairCodeBox}>
                    <span className={styles.pairCode}>
                      {status.pairing?.code ?? "----"}
                    </span>
                    {status.pairing && (
                      <span className={styles.pairMeta}>
                        {pairExpired
                          ? t("Expired")
                          : t("Expires in {time}", { time: formatCountdown(status.pairing.expires_at_ms, nowMs) })}
                      </span>
                    )}
                  </div>

                  {activePairUrl && (
                    <div className={styles.urlBox}>
                      <code className={styles.urlCode} title={activePairUrl}>{activePairUrl}</code>
                    </div>
                  )}

                  <div className={styles.pairButtons}>
                    <Button
                      size="small"
                      disabled={!activePairUrl}
                      onClick={() => void handleCopyLink()}
                    >
                      <Icon icon={copyIcon} size="1em" />
                      <span>{t("Copy link")}</span>
                    </Button>
                  </div>
                </div>
              </div>
            ) : (
              <div className={styles.emptyInline}>
                {t("Enable Phone Remote Control to start the LAN server and generate a pairing QR code.")}
              </div>
            )}
          </div>
        </div>

        {/* Paired Devices Table */}
        <div className={styles.devicesSection}>
          <div className={styles.subcardHeader}>
            <strong>{t("Paired devices")}</strong>
          </div>

          {devices.length > 0 ? (
            <table className={styles.deviceTable}>
              <thead>
                <tr>
                  <th>{t("Device")}</th>
                  <th>{t("Device ID")}</th>
                  <th>{t("Verification code")}</th>
                  <th>{t("Status")}</th>
                  <th>{t("Created")}</th>
                  <th>{t("Last seen")}</th>
                  <th aria-label={t("Actions")} />
                </tr>
              </thead>
              <tbody>
                {devices.map((device) => {
                  const busy = deviceBusyId === device.id;
                  return (
                    <tr key={device.id}>
                      <td className={styles.deviceLabel}>{device.label || t("Unnamed device")}</td>
                      <td className={styles.deviceIdCell} title={device.id}>{shortDeviceId(device.id)}</td>
                      <td className={styles.mono}>{device.verification_code || "-"}</td>
                      <td>
                        <span className={styles.statusPill} data-state={device.status}>
                          <span className={styles.statusDot} />
                          <span>{deviceStatusLabel(device.status)}</span>
                        </span>
                      </td>
                      <td className={styles.mono}>{formatTimestamp(device.created_at_ms)}</td>
                      <td className={styles.mono}>{formatTimestamp(device.last_used_at_ms)}</td>
                      <td>
                        <div className={styles.deviceActions}>
                          {device.status === "pending" && (
                            <>
                              <Button
                                variant="primary"
                                size="small"
                                disabled={busy}
                                onClick={() => void handleApproveDevice(device)}
                              >
                                {t("Approve")}
                              </Button>
                              <Button
                                size="small"
                                disabled={busy}
                                onClick={() => void handleRejectDevice(device)}
                              >
                                {t("Reject")}
                              </Button>
                            </>
                          )}
                          {device.status !== "revoked" && device.status !== "rejected" && (
                            <Button
                              size="small"
                              disabled={busy}
                              onClick={() => void handleRevokeDevice(device)}
                            >
                              {t("Revoke")}
                            </Button>
                          )}
                        </div>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          ) : (
            <div className={styles.emptyInline}>
              {t("No paired phones yet. Scan the QR code from your phone to connect.")}
            </div>
          )}
        </div>
      </div>
    </Card>
  );
}
