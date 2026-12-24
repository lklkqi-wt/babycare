import { useEffect, useState } from "react";
import { CircleAlert, Cloud, Download, HardDrive, LoaderCircle, RefreshCw, Server, Upload } from "lucide-react";
import type { CloudRemoteInfo, CloudStatus } from "../types";
import { api, errorMessage } from "../lib/api";
import { cx, useToast } from "./ui";

function pad2(value: number): string {
  return String(value).padStart(2, "0");
}

function formatWhen(value: string | null): string {
  if (!value) return "尚未同步";
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  return (date.getMonth() + 1) + "月" + date.getDate() + "日 " + pad2(date.getHours()) + ":" + pad2(date.getMinutes());
}

function formatBytes(bytes: number): string {
  if (bytes < 1024 * 1024) return Math.max(1, Math.round(bytes / 1024)) + " KB";
  return (bytes / 1024 / 1024).toFixed(2) + " MB";
}

export function CloudStorageCard({ refreshKey }: { refreshKey: number }) {
  const { notify } = useToast();
  const [status, setStatus] = useState<CloudStatus | null>(null);
  const [host, setHost] = useState("");
  const [port, setPort] = useState("22");
  const [user, setUser] = useState("root");
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [success, setSuccess] = useState<string | null>(null);
  const [remote, setRemote] = useState<CloudRemoteInfo | null>(null);
  const [confirmOverwrite, setConfirmOverwrite] = useState(false);
  const [confirmRestore, setConfirmRestore] = useState(false);

  const working = busy !== null;
  const mode = status?.config.mode ?? "local";

  useEffect(() => {
    let cancelled = false;
    api.getCloudStatus()
      .then((next) => {
        if (cancelled) return;
        setStatus(next);
        setHost(next.config.host);
        setPort(String(next.config.port));
        setUser(next.config.user);
      })
      .catch((err) => {
        if (!cancelled) setError(errorMessage(err));
      });
    return () => { cancelled = true; };
  }, [refreshKey]);

  const applyStatus = (next: CloudStatus) => setStatus(next);

  async function persistConnection(): Promise<CloudStatus> {
    const portNumber = Number(port);
    if (!Number.isInteger(portNumber) || portNumber < 1 || portNumber > 65535) {
      throw new Error("SSH 端口需要在 1–65535 之间。");
    }
    if (!host.trim()) throw new Error("请填写服务器 IP 或主机名。");
    if (!user.trim()) throw new Error("请填写 SSH 用户名。");
    const next = await api.saveCloudConnection(host.trim(), portNumber, user.trim());
    applyStatus(next);
    return next;
  }

  async function refreshStatus() {
    if (working) return;
    setBusy("refresh"); setError(null);
    try {
      const next = await api.getCloudStatus();
      applyStatus(next);
      setHost(next.config.host);
      setPort(String(next.config.port));
      setUser(next.config.user);
      setRemote(null);
    } catch (err) { setError(errorMessage(err)); }
    finally { setBusy(null); }
  }

  async function testConnection() {
    if (working) return;
    setBusy("test"); setError(null); setSuccess(null);
    try {
      await persistConnection();
      const info = await api.testCloudConnection();
      setRemote(info);
      setSuccess(info.hasData
        ? "连接成功。服务器上有第 " + info.revision + " 版快照：" + (info.recordCount ?? "—") + " 条记录 · " + formatBytes(info.size) + " · " + formatWhen(info.savedAt)
        : "连接成功，但服务器上还没有数据快照。");
    } catch (err) { setError(errorMessage(err)); }
    finally { setBusy(null); }
  }

  async function uploadLocal(force = false): Promise<boolean> {
    await persistConnection();
    const info = await api.cloudUpload(force);
    const next = await api.getCloudStatus();
    applyStatus(next);
    setConfirmOverwrite(false);
    setRemote(null);
    setSuccess(info.uploaded
      ? "已上传到服务器：第 " + info.revision + " 版 · " + formatBytes(info.size) + " · " + formatWhen(info.savedAt)
      : "服务器已经是最新版本（第 " + info.revision + " 版），无需重复上传。");
    return true;
  }

  async function uploadNow() {
    if (working) return;
    setBusy("upload"); setError(null); setSuccess(null);
    try { await uploadLocal(false); notify("已上传本地数据到服务器"); }
    catch (err) {
      const message = errorMessage(err);
      setError(message);
      if (message.includes("服务器上已有另一份数据")) setConfirmOverwrite(true);
    } finally { setBusy(null); }
  }

  async function activateServer(force = false) {
    if (working) return;
    setBusy("activate"); setError(null); setSuccess(null);
    try {
      await uploadLocal(force);
      const next = await api.setCloudMode("server");
      applyStatus(next);
      notify(force ? "已用本地数据覆盖服务器，并启用服务器存储" : "已启用服务器存储，之后会自动同步");
    } catch (err) {
      const message = errorMessage(err);
      setError(message);
      if (message.includes("服务器上已有另一份数据")) setConfirmOverwrite(true);
    } finally { setBusy(null); }
  }

  async function switchToLocal() {
    if (working) return;
    setBusy("local"); setError(null); setSuccess(null);
    try {
      const next = await api.setCloudMode("local");
      applyStatus(next);
      setConfirmOverwrite(false);
      notify("已切换到本地存储：之后只保存在这台电脑");
    } catch (err) { setError(errorMessage(err)); }
    finally { setBusy(null); }
  }

  async function askRestore() {
    if (working) return;
    setBusy("check-restore"); setError(null); setSuccess(null); setConfirmOverwrite(false);
    try {
      await persistConnection();
      const info = await api.testCloudConnection();
      setRemote(info);
      if (!info.hasData) { setError("服务器上还没有数据快照，无法恢复。"); return; }
      setConfirmRestore(true);
    } catch (err) { setError(errorMessage(err)); }
    finally { setBusy(null); }
  }

  async function restoreNow() {
    if (working) return;
    setBusy("restore"); setError(null);
    try {
      const info = await api.cloudDownload();
      setConfirmRestore(false);
      notify("已从服务器恢复第 " + info.revision + " 版（" + info.recordCount + " 条记录），正在刷新…");
      window.setTimeout(() => window.location.reload(), 350);
    } catch (err) { setError(errorMessage(err)); }
    finally { setBusy(null); }
  }

  if (!status) {
    return (
      <section className="card cloud-card" aria-label="本地与服务器存储">
        <div className="card-head">
          <div><span className="card-kicker">LOCAL OR YOUR SERVER</span><h2>本地 / 服务器存储</h2></div>
        </div>
        {error ? <p className="cloud-error" role="alert"><CircleAlert size={14} /> {error}</p> : <p className="info-note"><LoaderCircle size={14} className="spin" /> 正在读取存储设置…</p>}
      </section>
    );
  }

  return (
    <section className="card cloud-card" aria-label="本地与服务器存储">
      <div className="card-head">
        <div>
          <span className="card-kicker">LOCAL OR YOUR SERVER</span>
          <h2>本地 / 服务器存储</h2>
        </div>
        <span className={cx("cloud-badge", mode === "server" && "server")}>
          {mode === "server" ? <Cloud size={13} /> : <HardDrive size={13} />}
          {mode === "server" ? "服务器存储" : "本地存储"}
        </span>
      </div>

      <p className="cloud-intro">
        {mode === "server"
          ? "服务器存储已启用：服务器快照为准，本机修改会自动合并上传；断网时先保存在本机，恢复后再同步。"
          : "当前只用这台电脑的 SQLite。选择服务器存储后，会把数据快照通过专用 SSH 密钥保存到你的服务器，并自动同步后续修改。"}
      </p>

      <div className="cloud-mode-options" role="group" aria-label="选择数据存储方式">
        <button type="button" className={cx("cloud-mode-option", mode === "local" && "active")} aria-pressed={mode === "local"} onClick={() => void switchToLocal()} disabled={working || mode === "local"}>
          <span className="cloud-mode-icon"><HardDrive size={19} /></span>
          <span><strong>本地存储</strong><small>只保存在这台电脑</small></span>
        </button>
        <button type="button" className={cx("cloud-mode-option", mode === "server" && "active")} aria-pressed={mode === "server"} onClick={() => void activateServer(false)} disabled={working || mode === "server"}>
          <span className="cloud-mode-icon"><Server size={19} /></span>
          <span><strong>服务器存储</strong><small>自动同步 · 可从服务器恢复</small></span>
        </button>
      </div>

      <details className="cloud-connection">
        <summary>服务器连接设置 <span className="cloud-conn-state">{status.keyConfigured ? "专用密钥已配置" : "未配置专用密钥"}</span></summary>
        <div className="cloud-conn-grid">
          <label>服务器地址<input value={host} onChange={(event) => setHost(event.target.value)} placeholder="服务器 IP 或主机名" spellCheck={false} /></label>
          <label>SSH 端口<input value={port} onChange={(event) => setPort(event.target.value)} inputMode="numeric" placeholder="22" /></label>
          <label>SSH 用户<input value={user} onChange={(event) => setUser(event.target.value)} placeholder="root" spellCheck={false} /></label>
        </div>
        <p className="cloud-hint">使用专用 SSH 密钥连接你已授权的服务器，不开放额外的 HTTP 端口。保存设置或测试连接时会先验证这些字段。</p>
      </details>

      <div className="cloud-status-rows">
        <div><span>本机数据库</span><strong>{status.localRecordCount} 条记录 · {formatBytes(status.localSize)}</strong></div>
        <div><span>服务器版本</span><strong>{status.config.revision > 0 ? "第 " + status.config.revision + " 版" : "还没有快照"}</strong></div>
        <div><span>上次同步</span><strong>{status.config.lastSyncAt ? formatWhen(status.config.lastSyncAt) : "尚未同步"}</strong></div>
      </div>
      {mode === "server" && status.dirty && (
        <p className="cloud-dirty"><LoaderCircle size={13} className={busy === "upload" || busy === "activate" ? "spin" : undefined} /> 本机有修改等待同步，后台会自动合并上传。</p>
      )}
      {status.config.lastMergeAt && status.config.lastMergeSummary && (
        <p className="cloud-merge-note" title={status.config.lastMergeSummary}>
          <RefreshCw size={13} /> 上次自动合并：{formatWhen(status.config.lastMergeAt)} · {status.config.lastMergeSummary}
        </p>
      )}
      {status.config.lastError && (
        <p className="cloud-error"><CircleAlert size={14} /> {status.config.lastError}</p>
      )}
      {error && <p className="cloud-error" role="alert"><CircleAlert size={14} /> {error}</p>}
      {success && <p className="cloud-success" role="status">{success}</p>}
      {confirmOverwrite && (
        <div className="cloud-confirm" role="group" aria-label="确认覆盖服务器">
          <p>服务器上已有另一份数据。要用本地数据覆盖它并启用服务器存储吗？</p>
          <div><button type="button" className="btn btn-primary btn-small" onClick={() => void activateServer(true)} disabled={working}>确认覆盖并启用</button><button type="button" className="btn btn-ghost btn-small" onClick={() => setConfirmOverwrite(false)} disabled={working}>取消</button></div>
        </div>
      )}
      {confirmRestore && (
        <div className="cloud-confirm" role="group" aria-label="确认从服务器恢复">
          <p>会用服务器第 {remote?.revision ?? status.config.revision} 版数据覆盖本机现有数据。恢复前会自动备份当前本机数据库，且 QQ 机器人会短暂重启。确定继续吗？</p>
          <div><button type="button" className="btn btn-primary btn-small" onClick={() => void restoreNow()} disabled={working}>确认从服务器恢复</button><button type="button" className="btn btn-ghost btn-small" onClick={() => setConfirmRestore(false)} disabled={working}>取消</button></div>
        </div>
      )}

      <div className="cloud-actions">
        <button type="button" className="btn btn-ghost btn-small" onClick={() => void refreshStatus()} disabled={working}>
          {busy === "refresh" ? <LoaderCircle size={14} className="spin" /> : <RefreshCw size={14} />} 刷新状态
        </button>
        <button type="button" className="btn btn-ghost btn-small" onClick={() => void testConnection()} disabled={working}>
          {busy === "test" ? <LoaderCircle size={14} className="spin" /> : <Cloud size={14} />} 测试连接
        </button>
        <button type="button" className="btn btn-ghost btn-small" onClick={() => void uploadNow()} disabled={working}>
          {busy === "upload" ? <LoaderCircle size={14} className="spin" /> : <Upload size={14} />} {mode === "server" ? "立即同步" : "上传到服务器"}
        </button>
        <button type="button" className="btn btn-ghost btn-small" onClick={() => void askRestore()} disabled={working}>
          {busy === "check-restore" ? <LoaderCircle size={14} className="spin" /> : <Download size={14} />} 从服务器恢复
        </button>
      </div>
      {remote && (
        <p className="cloud-remote">
          服务器快照：{remote.hasData ? "第 " + remote.revision + " 版 · " + formatBytes(remote.size) + " · " + formatWhen(remote.savedAt) + " · 设备 " + (remote.device ?? "未知") : "还没有数据"}
        </p>
      )}
    </section>
  );
}
