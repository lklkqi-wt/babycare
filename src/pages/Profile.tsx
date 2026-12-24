import { useEffect, useMemo, useState, type FormEvent } from "react";
import {
  Activity,
  Baby as BabyIcon,
  CircleAlert,
  Database,
  FileDown,
  FileJson,
  FileUp,
  HeartPulse,
  LoaderCircle,
  LockKeyhole,
  NotebookText,
  ShieldCheck,
  Sparkles,
  Sprout,
  Trash2,
  X,
} from "lucide-react";
import { open, save as saveFileDialog } from "@tauri-apps/plugin-dialog";
import type { AppInfo, Baby, DiaryImportPreview, Gender } from "../types";
import { api, errorMessage } from "../lib/api";
import { ageParts, ageText, genderText, parseDateKey, relativeDayLabel, todayKey } from "../lib/date";
import { Avatar, ConfirmDialog, CopyButton, FormField, cx, useToast } from "../components/ui";
import { CloudStorageCard } from "../components/CloudStorageCard";
import { RemindersCard } from "../components/RemindersCard";

const GENDERS: Array<{ value: Gender; label: string; symbol: string }> = [
  { value: "girl", label: "女孩", symbol: "♀" },
  { value: "boy", label: "男孩", symbol: "♂" },
  { value: "unknown", label: "先不设置", symbol: "·" },
];

const FUTURE_FEATURES = [
  { icon: HeartPulse, tone: "peach", title: "疫苗接种", text: "接种日程与提醒" },
  { icon: Activity, tone: "mint", title: "体温与睡眠", text: "更多健康小信号" },
  { icon: Sparkles, tone: "sun", title: "辅食日记", text: "第一口的每一次尝试" },
  { icon: BabyIcon, tone: "lilac", title: "多宝宝档案", text: "给二宝也留一个位置" },
];

export function ProfilePage({
  baby,
  refreshKey,
  onUpdated,
  onCleared,
  onDataChanged,
}: {
  baby: Baby;
  refreshKey: number;
  onUpdated: (baby: Baby) => void;
  onCleared: () => void;
  onDataChanged: () => void;
}) {
  const { notify } = useToast();
  const today = todayKey();
  const [name, setName] = useState(baby.name);
  const [birthday, setBirthday] = useState(baby.birthday);
  const [gender, setGender] = useState<Gender>(baby.gender);
  const [formError, setFormError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [info, setInfo] = useState<AppInfo | null>(null);
  const [clearOpen, setClearOpen] = useState(false);
  const [clearing, setClearing] = useState(false);
  const [pickingImport, setPickingImport] = useState(false);
  const [importPath, setImportPath] = useState<string | null>(null);
  const [importPreview, setImportPreview] = useState<DiaryImportPreview | null>(null);
  const [importingMode, setImportingMode] = useState<"merge" | "replace" | null>(null);
  const [importError, setImportError] = useState<string | null>(null);
  const [exporting, setExporting] = useState(false);

  const dirty = name.trim() !== baby.name || birthday !== baby.birthday || gender !== baby.gender;
  const daysInWorld = useMemo(() => ageParts(baby.birthday, today).totalDays + 1, [baby.birthday, today]);
  const birthdayDate = parseDateKey(baby.birthday);

  useEffect(() => {
    setName(baby.name);
    setBirthday(baby.birthday);
    setGender(baby.gender);
    setFormError(null);
  }, [baby]);

  useEffect(() => {
    let cancelled = false;
    api
      .getAppInfo()
      .then((result) => {
        if (!cancelled) setInfo(result);
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, [refreshKey, baby, clearOpen]);

  const save = async (event: FormEvent) => {
    event.preventDefault();
    if (saving || !dirty) return;
    setFormError(null);
    if (!name.trim()) {
      setFormError("宝宝的名字不能为空。");
      return;
    }
    if (!birthday) {
      setFormError("请选择宝宝的生日。");
      return;
    }
    setSaving(true);
    try {
      const updated = await api.updateBaby(baby.id, name.trim(), birthday, gender);
      onUpdated(updated);
      notify("宝宝档案已更新");
    } catch (err) {
      setFormError(errorMessage(err));
    } finally {
      setSaving(false);
    }
  };

  const clearAll = async () => {
    if (clearing) return;
    setClearing(true);
    try {
      await api.clearAllData();
      setClearOpen(false);
      notify("已清空全部数据");
      onCleared();
    } catch (err) {
      notify(errorMessage(err), "error");
    } finally {
      setClearing(false);
    }
  };

  const pickImportFile = async () => {
    if (pickingImport) return;
    setPickingImport(true);
    try {
      const selected = await open({
        title: "选择宝宝成长日记 JSON",
        multiple: false,
        directory: false,
        filters: [{ name: "宝宝成长日记 JSON", extensions: ["json"] }],
      });
      if (typeof selected !== "string") return;
      const preview = await api.previewDiaryImport(selected);
      setImportPath(selected);
      setImportPreview(preview);
      setImportError(null);
    } catch (err) {
      notify(errorMessage(err), "error");
    } finally {
      setPickingImport(false);
    }
  };

  const closeImportDialog = () => {
    if (importingMode) return;
    setImportPreview(null);
    setImportPath(null);
    setImportError(null);
  };

  const runImport = async (mode: "merge" | "replace") => {
    if (!importPath || importingMode) return;
    setImportingMode(mode);
    setImportError(null);
    try {
      const result = await api.importDiaryFile(importPath, mode);
      setImportPreview(null);
      setImportPath(null);
      if (mode === "replace") {
        notify(`已用备份替换当前记录：共 ${result.totalRecords} 条记录`);
      } else {
        notify(result.skipped > 0 ? `已导入 ${result.imported} 条记录，跳过 ${result.skipped} 条已有记录` : `已导入 ${result.imported} 条记录`);
      }
      onDataChanged();
    } catch (err) {
      setImportError(errorMessage(err));
    } finally {
      setImportingMode(null);
    }
  };

  const exportDiary = async () => {
    if (exporting) return;
    setExporting(true);
    try {
      const selected = await saveFileDialog({
        title: "导出宝宝成长日记 JSON",
        defaultPath: `baby-diary-${todayKey()}.json`,
        filters: [{ name: "宝宝成长日记 JSON", extensions: ["json"] }],
      });
      if (typeof selected !== "string") return;
      const result = await api.exportDiaryFile(selected);
      notify(`已导出 ${result.entryCount} 条记录到 ${result.fileName}（${result.path}）`);
    } catch (err) {
      notify(errorMessage(err), "error");
    } finally {
      setExporting(false);
    }
  };

  return (
    <div className="page profile-page">
      <header className="page-head profile-head">
        <div className="page-head-copy">
          <span className="eyebrow">ALL ABOUT YOU</span>
          <h1>宝宝档案</h1>
          <p className="page-sub">关于这个小小的人儿，和这份只属于你们的手账。</p>
        </div>
      </header>

      <section className="profile-banner">
        <div className="profile-banner-orb orb-a" />
        <div className="profile-banner-orb orb-b" />
        <Avatar name={baby.name} gender={baby.gender} size={88} />
        <div className="profile-banner-main">
          <span className="profile-banner-eyebrow">LITTLE PERSON · {genderText(baby.gender)}</span>
          <h2>{baby.name}</h2>
          <div className="profile-chips">
            <span>{genderText(baby.gender)}</span>
            <span>{birthdayDate.getFullYear()}年{birthdayDate.getMonth() + 1}月{birthdayDate.getDate()}日出生</span>
            <span>{ageText(baby.birthday, today)}</span>
            <span>生日 · 每年 {birthdayDate.getMonth() + 1} 月 {birthdayDate.getDate()} 日</span>
          </div>
        </div>
        <div className="profile-days">
          <span className="profile-days-kicker">DAYS OF GROWING</span>
          <strong>{daysInWorld}</strong>
          <span>来到世界的第 {daysInWorld} 天</span>
        </div>
        <div className="profile-banner-leaf leaf-a" aria-hidden="true" />
        <div className="profile-banner-leaf leaf-b" aria-hidden="true" />
      </section>

      <div className="profile-grid">
        <section className="card profile-edit-card">
          <div className="card-head">
            <div>
              <span className="card-kicker">PROFILE</span>
              <h2>编辑宝宝档案</h2>
            </div>
            <span className="profile-edit-note"><NotebookText size={15} />修改会即时同步到全应用</span>
          </div>
          <form onSubmit={save} className="profile-form" noValidate>
            <div className="profile-form-grid">
              <FormField label="宝宝的名字" htmlFor="profile-name">
                <input
                  id="profile-name"
                  className="text-input"
                  type="text"
                  maxLength={20}
                  value={name}
                  onChange={(event) => {
                    setName(event.target.value);
                    setFormError(null);
                  }}
                  placeholder="宝宝的名字"
                  autoComplete="off"
                />
              </FormField>
              <FormField label="宝宝的生日" htmlFor="profile-birthday" hint={birthday && birthday <= today ? `来到世界的第 ${ageParts(birthday, today).totalDays + 1} 天` : undefined}>
                <input
                  id="profile-birthday"
                  className="text-input"
                  type="date"
                  max={today}
                  value={birthday}
                  onChange={(event) => {
                    setBirthday(event.target.value);
                    setFormError(null);
                  }}
                />
              </FormField>
            </div>

            <div className="form-field">
              <span className="field-label">性别</span>
              <div className="gender-options profile-gender-options" role="radiogroup" aria-label="宝宝性别">
                {GENDERS.map((item) => (
                  <button
                    key={item.value}
                    type="button"
                    role="radio"
                    aria-checked={gender === item.value}
                    className={cx("gender-option", `gender-${item.value}`, gender === item.value && "selected")}
                    onClick={() => {
                      setGender(item.value);
                      setFormError(null);
                    }}
                  >
                    <span className="gender-symbol">{item.symbol}</span>
                    <span>{item.label}</span>
                  </button>
                ))}
              </div>
            </div>

            {formError && (
              <div className="editor-error" role="alert">
                <CircleAlert size={17} />
                <span>{formError}</span>
              </div>
            )}

            <div className="profile-form-foot">
              <span className="field-hint">修改档案不会改变已经记下的记录。</span>
              <button type="submit" className="btn btn-primary" disabled={!dirty || saving}>
                {saving && <LoaderCircle size={16} className="spin" />}
                {saving ? "正在保存…" : "保存修改"}
              </button>
            </div>
          </form>
        </section>

        <div className="profile-side">
          <CloudStorageCard refreshKey={refreshKey} />
          <RemindersCard refreshKey={refreshKey} />
          <section className="card info-card">
            <div className="card-head">
              <div>
                <span className="card-kicker">LOCAL & PRIVATE</span>
                <h2>数据与存储</h2>
              </div>
              <span className="local-badge"><LockKeyhole size={13} />本机 SQLite</span>
            </div>
            <div className="info-rows">
              <div className="info-row">
                <span>数据库文件</span>
                <div className="info-path-row">
                  <code title={info?.dbPath}>{info?.dbPath ?? "读取中…"}</code>
                  {info?.dbPath && <CopyButton text={info.dbPath} label="复制" />}
                </div>
              </div>
              <div className="info-row inline">
                <span>档案与记录</span>
                <strong>{info ? `${info.babyCount} 位宝宝 · ${info.recordCount} 条记录` : "读取中…"}</strong>
              </div>
              <div className="info-row inline">
                <span>应用版本</span>
                <strong>v{info?.version ?? "1.0.0"}</strong>
              </div>
            </div>
            <p className="info-note"><Database size={14} />本机始终保留一份 SQLite 数据副本，方便离线使用。未开启服务器存储时只保存在这台电脑；开启后会将快照同步到你指定的服务器。需要原始本地备份时，可以先完全退出应用，再复制上面的数据库文件。</p>
            <div className="json-backup">
              <div className="json-backup-head">
                <span className="json-backup-icon"><FileJson size={18} /></span>
                <div>
                  <strong>宝宝成长日记 JSON</strong>
                  <small>baby-diary 格式 · version 1 · 可导入 / 导出</small>
                </div>
              </div>
              <p>支持与「baby-diary-日期.json」相同格式的文件。导入已有的历史日记，或导出当前全部记录作为 JSON 备份。</p>
              <div className="json-backup-actions">
                <button type="button" className="btn btn-ghost btn-small" onClick={() => void pickImportFile()} disabled={pickingImport || exporting || Boolean(importingMode)}>
                  {pickingImport ? <LoaderCircle size={15} className="spin" /> : <FileUp size={15} />}
                  {pickingImport ? "正在读取…" : "导入 JSON"}
                </button>
                <button type="button" className="btn btn-ghost btn-small" onClick={() => void exportDiary()} disabled={exporting || pickingImport || Boolean(importingMode)}>
                  {exporting ? <LoaderCircle size={15} className="spin" /> : <FileDown size={15} />}
                  {exporting ? "正在导出…" : "导出 JSON"}
                </button>
              </div>
              <small className="json-backup-note">JSON 仅包含宝宝档案与成长记录，不包含 QQ 绑定、聊天日志或机器人密钥。</small>
            </div>
          </section>

          <section className="card future-card">
            <div className="card-head">
              <div>
                <span className="card-kicker">COMING UP NEXT</span>
                <h2>更多功能，正在发芽</h2>
              </div>
              <span className="future-sprout"><Sprout size={18} /></span>
            </div>
            <div className="future-grid">
              {FUTURE_FEATURES.map((feature) => {
                const Icon = feature.icon;
                return (
                  <div className={cx("future-item", `tone-${feature.tone}`)} key={feature.title}>
                    <span className="future-item-icon"><Icon size={19} /></span>
                    <div>
                      <strong>{feature.title}</strong>
                      <small>{feature.text}</small>
                    </div>
                    <span className="future-tag">规划中</span>
                  </div>
                );
              })}
            </div>
            <p className="info-note"><ShieldCheck size={14} />数据库已为更多记录类型预留了扩展空间，未来会慢慢长出来。</p>
          </section>
        </div>
      </div>

      <section className="card danger-zone">
        <div className="danger-zone-copy">
          <span className="danger-zone-icon"><Trash2 size={19} /></span>
          <div>
            <h3>清空全部数据</h3>
            <p>会删除「{baby.name}」的档案、全部记录、QQ 绑定和消息日志，并停止 QQ 机器人服务。此操作不可撤销。</p>
          </div>
        </div>
        <button type="button" className="btn btn-danger-outline" onClick={() => setClearOpen(true)}>
          <Trash2 size={15} />
          清空全部数据
        </button>
      </section>

      {importPreview && importPath && (
        <DiaryImportDialog
          preview={importPreview}
          fileName={importPath.split(String.fromCharCode(92)).pop()?.split("/").pop() || importPath}
          busyMode={importingMode}
          error={importError}
          currentRecordCount={info?.recordCount ?? null}
          onCancel={closeImportDialog}
          onMerge={() => void runImport("merge")}
          onReplace={() => void runImport("replace")}
        />
      )}

      <ConfirmDialog
        open={clearOpen}
        title="确定要清空全部数据吗？"
        description={
          <div>
            <p>将永久删除「{baby.name}」的宝宝档案、<strong>{info?.recordCount ?? "全部"}</strong> 条成长记录、所有 QQ 绑定和消息日志，并停止 QQ 机器人。</p>
            <p>这个操作<strong>无法撤销</strong>，清空后会回到最初的欢迎页。</p>
          </div>
        }
        confirmLabel="确认清空"
        cancelLabel="我再想想"
        danger
        busy={clearing}
        onCancel={() => {
          if (!clearing) setClearOpen(false);
        }}
        onConfirm={() => void clearAll()}
      />
    </div>
  );
}

function sexText(sex: string): string {
  if (sex === "male") return "男孩";
  if (sex === "female") return "女孩";
  return "未设置性别";
}

function shortExportTime(value: string | null): string {
  if (!value) return "未注明";
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  return date.toLocaleString("zh-CN", { year: "numeric", month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit", hour12: false });
}

function DiaryImportDialog({
  preview,
  fileName,
  busyMode,
  error,
  currentRecordCount,
  onCancel,
  onMerge,
  onReplace,
}: {
  preview: DiaryImportPreview;
  fileName: string;
  busyMode: "merge" | "replace" | null;
  error: string | null;
  currentRecordCount: number | null;
  onCancel: () => void;
  onMerge: () => void;
  onReplace: () => void;
}) {
  const [confirmReplace, setConfirmReplace] = useState(false);
  const busy = busyMode !== null;

  useEffect(() => {
    setConfirmReplace(false);
  }, [preview]);

  useEffect(() => {
    if (error) setConfirmReplace(false);
  }, [error]);

  const countItems = [
    { label: "喂养", value: preview.counts.feed, tone: "sun" },
    { label: "大小便", value: preview.counts.diaper, tone: "mint" },
    { label: "补充剂", value: preview.counts.supplement, tone: "lilac" },
    { label: "体重", value: preview.counts.weight, tone: "peach" },
    { label: "身高", value: preview.counts.height, tone: "peach" },
  ].filter((item) => item.value > 0);

  return (
    <>
      <div
        className="modal-backdrop confirm-backdrop"
        onMouseDown={(event) => {
          if (event.target === event.currentTarget && !busy) onCancel();
        }}
      >
        <div className="diary-import-dialog" role="dialog" aria-modal="true" aria-label="导入 JSON 预览">
          <button type="button" className="icon-button confirm-close" onClick={onCancel} disabled={busy} aria-label="关闭">
            <X size={18} />
          </button>
          <div className="diary-import-head">
            <span className="confirm-symbol"><FileJson size={24} /></span>
            <div className="diary-import-title">
              <h3>导入 JSON 预览</h3>
              <p title={fileName}>{fileName}</p>
            </div>
          </div>

          <div className={cx("diary-import-baby", !preview.babyMatches && "mismatch")}>
            <div>
              <span>文件里的宝宝</span>
              <strong>{preview.babyName}</strong>
              <small>{preview.birthDate} · {sexText(preview.sex)}</small>
            </div>
            <span className={cx("diary-match-badge", !preview.babyMatches && "warn")}>
              {preview.babyMatches ? "与当前档案一致" : "与当前档案不同"}
            </span>
          </div>

          <div className="diary-import-meta">
            <div><span>日记条目</span><strong>{preview.totalEntries} 条</strong></div>
            <div><span>可新增</span><strong>{preview.newEntries} 条</strong></div>
            <div><span>文件导出时间</span><strong>{shortExportTime(preview.exportedAt)}</strong></div>
            <div><span>时间范围</span><strong>{preview.firstAt && preview.lastAt ? `${preview.firstAt} 至 ${preview.lastAt}` : "—"}</strong></div>
          </div>

          <div className="diary-import-counts" aria-label="按类型统计">
            {countItems.map((item) => (
              <span className={cx("diary-count", `tone-${item.tone}`)} key={item.label}>
                {item.label}<b>{item.value}</b>
              </span>
            ))}
            {preview.duplicateEntries > 0 && <span className="diary-count duplicate">已有<b>{preview.duplicateEntries}</b></span>}
            {countItems.length === 0 && <span className="diary-count-empty">文件里没有记录</span>}
          </div>

          {preview.warnings.map((warning, index) => (
            <div className="diary-import-warning" key={`${index}-${warning}`}>
              <CircleAlert size={16} />
              <span>{warning}</span>
            </div>
          ))}

          {error && (
            <div className="diary-import-error" role="alert">
              <CircleAlert size={16} />
              <span>{error}</span>
            </div>
          )}

          <div className="diary-import-help">
            <p><strong>合并导入：</strong>保留现有记录，只新增文件里没有的条目。宝宝名字和生日需要与当前档案一致，重复来源 ID 会自动跳过。</p>
            <p><strong>替换全部数据：</strong>清空当前记录，并把宝宝档案改为文件里的信息；QQ 绑定、聊天日志和机器人设置不会改变。</p>
          </div>

          <div className="diary-import-actions">
            <button type="button" className="btn btn-ghost" onClick={onCancel} disabled={busy}>取消</button>
            <button type="button" className="btn btn-danger-outline" onClick={() => setConfirmReplace(true)} disabled={busy}>
              替换全部数据
            </button>
            <button
              type="button"
              className="btn btn-primary"
              onClick={onMerge}
              disabled={busy || !preview.babyMatches || preview.newEntries === 0}
              title={!preview.babyMatches ? "宝宝档案不一致，不能合并" : undefined}
            >
              {busyMode === "merge" && <LoaderCircle size={16} className="spin" />}
              {preview.newEntries > 0 ? `合并导入 ${preview.newEntries} 条` : "合并导入（无新增）"}
            </button>
          </div>
          {!preview.babyMatches && (
            <p className="diary-import-blockhint">宝宝名字或生日不一致，无法合并。若要导入这个文件，请使用「替换全部数据」。</p>
          )}

          <ConfirmDialog
            open={confirmReplace}
            title="用文件替换全部数据？"
            description={
              <div>
                <p>将删除当前全部 <strong>{currentRecordCount ?? "现有"}</strong> 条记录和现有宝宝档案信息，改为文件里的「<strong>{preview.babyName}</strong>」（{preview.birthDate} · {sexText(preview.sex)}），然后导入 <strong>{preview.totalEntries}</strong> 条记录。</p>
                <p>QQ 绑定、聊天日志和机器人设置不会改变。此操作<strong>无法撤销</strong>。</p>
              </div>
            }
            confirmLabel="确认替换全部数据"
            cancelLabel="我再想想"
            danger
            busy={busyMode === "replace"}
            onCancel={() => {
              if (!busy) setConfirmReplace(false);
            }}
            onConfirm={onReplace}
          />
        </div>
      </div>
    </>
  );
}
