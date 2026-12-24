import { useCallback, useEffect, useState } from "react";
import { Bell, Clock3, LoaderCircle, RefreshCw, X } from "lucide-react";
import type { ReminderInfo } from "../types";
import { api, errorMessage } from "../lib/api";
import { useToast } from "./ui";

function formatReminderTime(value: string): string {
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  const pad = (part: number) => String(part).padStart(2, "0");
  return `${date.getMonth() + 1}月${date.getDate()}日 ${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

const STATUS_LABEL: Record<string, string> = {
  pending: "待提醒", sending: "发送中", sent: "已发送", failed: "发送失败", cancelled: "已取消",
};

/** Shows the server/QQ reminder queue and lets the desktop user snooze or cancel it. */
export function RemindersCard({ refreshKey }: { refreshKey: number }) {
  const { notify } = useToast();
  const [items, setItems] = useState<ReminderInfo[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [busyId, setBusyId] = useState<number | null>(null);

  const load = useCallback(async () => {
    try {
      const next = await api.listReminders();
      setItems(next);
      setError(null);
    } catch (err) { setError(errorMessage(err)); }
    finally { setLoading(false); }
  }, []);

  useEffect(() => {
    void load();
    const timer = window.setInterval(() => { void load(); }, 10000);
    return () => window.clearInterval(timer);
  }, [refreshKey, load]);

  const active = items.filter((item) => item.status !== "cancelled").slice(0, 8);
  const pendingCount = items.filter((item) => item.status === "pending" || item.status === "sending").length;

  async function act(id: number, run: () => Promise<boolean>, success: string) {
    setBusyId(id); setError(null);
    try {
      const ok = await run();
      if (!ok) { setError("这条提醒已经改变了状态，已为你刷新列表。"); }
      else { notify(success); }
      await load();
    } catch (err) { notify(errorMessage(err), "error"); }
    finally { setBusyId(null); }
  }

  return (
    <section className="card reminders-card" aria-label="提醒管理">
      <div className="card-head">
        <div>
          <span className="card-kicker">REMINDER QUEUE</span>
          <h2>提醒管理</h2>
        </div>
        <span className="reminders-count"><Bell size={13} />待提醒 {pendingCount} 条</span>
      </div>
      <p className="info-note">在 QQ 里说「30分钟后提醒我温奶」「明天早上8点提醒我吃药」「每天20:00提醒我吃维生素D3」都能创建。应用会每 10 秒刷新；取消或推迟后要等几秒同步到服务器。</p>
      {error && <p className="cloud-error" role="alert">{error}</p>}
      {loading ? (
        <p className="info-note"><LoaderCircle size={14} className="spin" /> 正在读取提醒…</p>
      ) : active.length === 0 ? (
        <p className="reminders-empty"><Clock3 size={15} /> 还没有待提醒或最近的提醒。去 QQ 里设一个吧。</p>
      ) : (
        <ul className="reminders-list">
          {active.map((item) => {
            const isPending = item.status === "pending" || item.status === "sending";
            const daily = item.repeatRule === "daily";
            const canSnooze = !daily && (isPending || item.status === "failed" || item.status === "sent");
            return (
              <li className="reminder-row" key={item.id}>
                <div className="reminder-copy">
                  <strong>{daily ? "每天 " : ""}{item.label} <small>#{item.id}</small></strong>
                  <span>{formatReminderTime(item.dueAt)} · {daily ? "重复" : "一次"} · {STATUS_LABEL[item.status] ?? item.status}{item.sentCount > 0 ? ` · 已发 ${item.sentCount} 次` : ""}</span>
                  {item.error && <span className="reminder-error">{item.error}</span>}
                </div>
                <div className="reminder-actions">
                  {canSnooze && (
                    <button type="button" className="btn btn-ghost btn-small" disabled={busyId === item.id} onClick={() => void act(item.id, () => api.snoozeReminder(item.id, 10), "已推迟 10 分钟，稍后自动同步")}>
                      <Clock3 size={13} />10 分钟
                    </button>
                  )}
                  {item.status !== "cancelled" && item.status !== "sent" && (
                    <button type="button" className="btn btn-ghost btn-small" disabled={busyId === item.id} onClick={() => void act(item.id, () => api.cancelReminder(item.id), "已取消提醒")}>
                      <X size={13} />取消
                    </button>
                  )}
                </div>
              </li>
            );
          })}
        </ul>
      )}
      <div className="reminders-foot">
        <button type="button" className="text-link" onClick={() => void load()} disabled={loading || busyId !== null}>
          <RefreshCw size={13} className={loading ? "spin" : undefined} />刷新提醒
        </button>
      </div>
    </section>
  );
}
