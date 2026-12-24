import { useEffect, useMemo, useRef, useState, type FormEvent } from "react";
import { Download, FileSpreadsheet, FileText, Folder, FolderOpen, Image as ImageIcon, LoaderCircle, Pencil, Plus, RefreshCw, Trash2, Upload, X } from "lucide-react";
import { open as openFileDialog, save as saveFileDialog } from "@tauri-apps/plugin-dialog";
import type { Baby, CheckupFileInfo, CheckupRecord } from "../types";
import { api, errorMessage } from "../lib/api";
import { todayKey } from "../lib/date";
import { ConfirmDialog, EmptyState, LoadingBlock, useToast } from "../components/ui";

type DraftFile = Pick<CheckupFileInfo, "sha256" | "originalName" | "mime" | "sizeBytes">;

type FolderPath = { hospital: string | null; kind: string | null; type: string | null; title: string | null };
type RecordKind = "exam_report" | "medical_record";
type GroupInfo = { name: string; visits: number; hospitals: number; types: number; files: number; latest: string };

const EMPTY_PATH: FolderPath = { hospital: null, kind: null, type: null, title: null };
const UNTYPED = "未分类";
const UNSET_HOSPITAL = "未填写医院";
const DOCUMENT_KINDS: Array<{ value: RecordKind; label: string }> = [{ value: "exam_report", label: "检查报告" }, { value: "medical_record", label: "病历" }];
const FILE_FILTERS = [{
  name: "体检报告与照片",
  extensions: ["pdf", "jpg", "jpeg", "png", "webp", "gif", "bmp", "docx", "xlsx", "heic", "heif"],
}];
const TYPE_SUGGESTIONS = ["儿童保健体检", "血常规", "B超", "听力筛查", "视力筛查", "疫苗证明", "其他"];

function recordKindKey(record: CheckupRecord): RecordKind { return record.recordKind === "medical_record" ? "medical_record" : "exam_report"; }
function kindLabel(kind: string): string { return kind === "medical_record" ? "病历" : "检查报告"; }
function recordType(record: CheckupRecord): string { return record.checkupType.trim() || UNTYPED; }
function recordTitleKey(record: CheckupRecord): string { return record.title.trim().toLowerCase(); }
function recordHospital(record: CheckupRecord): string { return record.hospital.trim() || UNSET_HOSPITAL; }
function displayDate(value: string): string {
  const parts = value.split("-");
  if (parts.length !== 3) return value;
  return parts[0] + "年" + Number(parts[1]) + "月" + Number(parts[2]) + "日";
}
function formatBytes(bytes: number): string {
  if (bytes < 1024) return bytes + " B";
  if (bytes < 1024 * 1024) return (bytes / 1024).toFixed(bytes < 10240 ? 1 : 0) + " KB";
  return (bytes / 1024 / 1024).toFixed(1) + " MB";
}
function fileKind(file: { mime: string; originalName: string }): "image" | "pdf" | "sheet" | "other" {
  if (file.mime === "image/jpeg" || file.mime === "image/png" || file.mime === "image/webp" || file.mime === "image/gif" || file.mime === "image/bmp") return "image";
  if (file.mime === "application/pdf") return "pdf";
  if (file.mime.includes("spreadsheetml")) return "sheet";
  return "other";
}
function FileGlyph({ file }: { file: { mime: string; originalName: string } }) {
  const kind = fileKind(file);
  if (kind === "image") return <ImageIcon size={19} />;
  if (kind === "sheet") return <FileSpreadsheet size={19} />;
  return <FileText size={19} />;
}
function baseName(path: string): string { return path.split(/[\\/]/).pop() || path; }
function folderSummary(records: CheckupRecord[]): GroupInfo {
  const latest = records.reduce((best, record) => record.checkupDate > best ? record.checkupDate : best, "");
  return {
    name: "", visits: records.length,
    hospitals: new Set(records.map(recordHospital)).size,
    types: new Set(records.map(recordType)).size,
    files: records.reduce((total, record) => total + record.files.length, 0),
    latest,
  };
}

function PreviewModal({ file, record, onClose, onExport, onEdit, onDelete, exporting }: {
  file: CheckupFileInfo; record: CheckupRecord | null; onClose: () => void; onExport: () => void; onEdit: () => void; onDelete: () => void; exporting: boolean;
}) {
  const [url, setUrl] = useState<string | null>(null);
  const [mime, setMime] = useState(file.mime);
  const [error, setError] = useState<string | null>(null);
  const [natural, setNatural] = useState<{ width: number; height: number } | null>(null);
  // null means fit-to-window. A numeric value is an absolute CSS scale.
  const [zoom, setZoom] = useState<number | null>(null);
  const [viewport, setViewport] = useState({ width: 0, height: 0 });
  const viewportRef = useRef<HTMLDivElement | null>(null);
  const dragRef = useRef<{ x: number; y: number; left: number; top: number } | null>(null);

  useEffect(() => {
    let cancelled = false;
    let objectUrl: string | null = null;
    setUrl(null); setError(null); setMime(file.mime); setNatural(null); setZoom(null);
    api.readCheckupFile(file.sha256).then((preview) => {
      const binary = atob(preview.dataBase64);
      const bytes = new Uint8Array(binary.length);
      for (let i = 0; i < binary.length; i += 1) bytes[i] = binary.charCodeAt(i);
      objectUrl = URL.createObjectURL(new Blob([bytes], { type: preview.mime }));
      if (cancelled) { URL.revokeObjectURL(objectUrl); return; }
      setMime(preview.mime);
      setUrl(objectUrl);
    }).catch((err) => { if (!cancelled) setError(errorMessage(err)); });
    return () => { cancelled = true; if (objectUrl) URL.revokeObjectURL(objectUrl); };
  }, [file.sha256, file.mime]);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => { if (event.key === "Escape") onClose(); };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  const kind = fileKind({ mime, originalName: file.originalName });
  const isImage = Boolean(url) && kind === "image";
  useEffect(() => {
    const element = viewportRef.current;
    if (!element) return;
    const measure = () => setViewport((previous) => { const width = element.clientWidth; const height = element.clientHeight; return previous.width === width && previous.height === height ? previous : { width, height }; });
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, [isImage, url]);

  // Leave a clear inset on every side in fit mode. Rounding down and a stable
  // scrollbar gutter prevent a 1px scrollbar toggle from feeding back into the
  // measured viewport size and making the image flicker forever.
  const availableWidth = Math.max(100, viewport.width - 56);
  const availableHeight = Math.max(100, viewport.height - 56);
  const fitScale = natural ? Math.min(1, availableWidth / natural.width, availableHeight / natural.height) : 1;
  const scale = zoom ?? fitScale;
  const displayWidth = natural ? Math.max(1, Math.floor(natural.width * scale)) : 0;
  const displayHeight = natural ? Math.max(1, Math.floor(natural.height * scale)) : 0;
  const canPan = isImage && Boolean(natural) && (displayWidth > viewport.width || displayHeight > viewport.height);
  const zoomBy = (factor: number) => setZoom(Math.min(8, Math.max(0.1, scale * factor)));

  function startDrag(event: React.PointerEvent<HTMLDivElement>) {
    if (!canPan || event.button !== 0 || !viewportRef.current) return;
    const element = viewportRef.current;
    dragRef.current = { x: event.clientX, y: event.clientY, left: element.scrollLeft, top: element.scrollTop };
    element.setPointerCapture(event.pointerId);
  }
  function moveDrag(event: React.PointerEvent<HTMLDivElement>) {
    const drag = dragRef.current; const element = viewportRef.current;
    if (!drag || !element) return;
    element.scrollLeft = drag.left - (event.clientX - drag.x);
    element.scrollTop = drag.top - (event.clientY - drag.y);
  }
  function endDrag() { dragRef.current = null; }

  return (
    <div className="modal-backdrop checkup-preview-backdrop" role="presentation" onMouseDown={(event) => { if (event.target === event.currentTarget) onClose(); }}>
      <section className="checkup-preview" role="dialog" aria-modal="true" aria-label="体检附件预览">
        <header className="checkup-preview-head">
          <div>
            <span className="eyebrow">ATTACHMENT</span>
            <h2>{file.originalName}</h2>
            <p>{formatBytes(file.sizeBytes)} · 只读预览</p>
          </div>
          <div className="checkup-preview-actions">
            {record && <button type="button" className="btn btn-ghost btn-small" onClick={onEdit}><Pencil size={15} />编辑</button>}
            {record && <button type="button" className="btn btn-ghost btn-small checkup-delete-btn" onClick={onDelete}><Trash2 size={15} />删除</button>}
            <button type="button" className="btn btn-soft btn-small" onClick={onExport} disabled={exporting}>
              {exporting ? <LoaderCircle size={15} className="spin" /> : <Download size={15} />}导出原始文件
            </button>
            <button type="button" className="editor-close" onClick={onClose} aria-label="关闭预览"><X size={18} /></button>
          </div>
        </header>
        {isImage && natural && (
          <div className="checkup-zoom-tools" role="toolbar" aria-label="图片缩放工具">
            <button type="button" onClick={() => zoomBy(1 / 1.25)} aria-label="缩小图片">−</button>
            <span>{Math.round(scale * 100)}%</span>
            <button type="button" onClick={() => zoomBy(1.25)} aria-label="放大图片">＋</button>
            <button type="button" className={zoom === null ? "active" : ""} onClick={() => setZoom(null)}>适应窗口</button>
            <button type="button" className={zoom === 1 ? "active" : ""} onClick={() => setZoom(1)}>原始大小</button>
            <small>{canPan ? "拖动图片或滚动滚动条查看全部内容" : "可用 ＋ 放大后滚动查看细节"}</small>
          </div>
        )}
        <div className="checkup-preview-body">
          {error ? (
            <div className="checkup-preview-message"><p>{error}</p></div>
          ) : !url ? (
            <div className="checkup-preview-message"><LoaderCircle size={22} className="spin" /><p>正在读取附件…</p></div>
          ) : kind === "image" ? (
            <div className={"checkup-preview-viewport" + (canPan ? " can-pan" : "")} ref={viewportRef} onPointerDown={startDrag} onPointerMove={moveDrag} onPointerUp={endDrag} onPointerCancel={endDrag}>
              <div className="checkup-preview-canvas" style={{ width: Math.max(displayWidth + 40, viewport.width || 1) }}>
                <img src={url} alt={file.originalName} className="checkup-preview-image" draggable={false} onLoad={(event) => { setNatural({ width: event.currentTarget.naturalWidth, height: event.currentTarget.naturalHeight }); setZoom(null); }} style={{ width: displayWidth + "px", height: "auto" }} />
              </div>
            </div>
          ) : kind === "pdf" ? (
            <iframe src={url} title={file.originalName} className="checkup-preview-frame" />
          ) : (
            <div className="checkup-preview-message"><FileText size={30} /><p>这个格式暂不支持 App 内直接预览。</p><p>请点击「导出原始文件」，再用电脑上的对应程序打开。</p></div>
          )}
        </div>
      </section>
    </div>
  );
}

function CheckupEditor({ initial, defaultKind = "exam_report", defaultType = "", defaultHospital = "", onClose, onSaved }: {
  initial: CheckupRecord | null; defaultKind?: RecordKind; defaultType?: string; defaultHospital?: string; onClose: () => void; onSaved: (record: CheckupRecord) => void;
}) {
  const { notify } = useToast();
  const [checkupDate, setCheckupDate] = useState(initial?.checkupDate ?? todayKey());
  const [recordKind, setRecordKind] = useState<RecordKind>(initial ? recordKindKey(initial) : defaultKind);
  const [title, setTitle] = useState(initial?.title ?? "");
  const [checkupType, setCheckupType] = useState(initial?.checkupType ?? defaultType);
  const [hospital, setHospital] = useState(initial?.hospital ?? defaultHospital);
  const [department, setDepartment] = useState(initial?.department ?? "");
  const [notes, setNotes] = useState(initial?.notes ?? "");
  const [files, setFiles] = useState<DraftFile[]>(() => (initial?.files ?? []).map((file) => ({ sha256: file.sha256, originalName: file.originalName, mime: file.mime, sizeBytes: file.sizeBytes })));
  const [picking, setPicking] = useState(false);
  const [saving, setSaving] = useState(false);
  const [formError, setFormError] = useState<string | null>(null);
  const busy = saving || picking;

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => { if (event.key === "Escape" && !busy) onClose(); };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [busy, onClose]);

  async function addFiles() {
    if (picking || saving) return;
    setPicking(true);
    try {
      const selected = await openFileDialog({ title: "选择体检报告或检查单", multiple: true, directory: false, filters: FILE_FILTERS });
      const paths = Array.isArray(selected) ? selected : selected ? [selected] : [];
      if (paths.length === 0) return;
      let next = [...files];
      let added = 0;
      for (const path of paths) {
        try {
          const staged = await api.importCheckupFile(path);
          if (next.some((file) => file.sha256 === staged.sha256)) { notify(staged.originalName + " 已经在附件里了"); continue; }
          next = [...next, { sha256: staged.sha256, originalName: staged.originalName, mime: staged.mime, sizeBytes: staged.sizeBytes }];
          added += 1;
        } catch (err) { notify(baseName(path) + "：" + errorMessage(err), "error"); }
      }
      setFiles(next);
      if (added > 0) notify("已添加 " + added + " 个附件，保存记录后生效");
    } catch (err) { notify(errorMessage(err), "error"); }
    finally { setPicking(false); }
  }

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (busy) return;
    if (!title.trim()) { setFormError("请填写体检标题，例如「儿童保健体检」或「血常规」。"); return; }
    setSaving(true); setFormError(null);
    try {
      const saved = await api.saveCheckup({
        id: initial?.id ?? null, checkupDate, title: title.trim(), checkupType: checkupType.trim(), recordKind, hospital: hospital.trim(), department: department.trim(), notes: notes.trim(),
        files: files.map((file) => ({ sha256: file.sha256, originalName: file.originalName, mime: file.mime })),
      });
      notify(initial ? "体检记录已更新" : "体检记录已保存");
      onSaved(saved);
    } catch (err) { setFormError(errorMessage(err)); }
    finally { setSaving(false); }
  }

  return (
    <div className="modal-backdrop" role="presentation" onMouseDown={(event) => { if (event.target === event.currentTarget && !busy) onClose(); }}>
      <form className="record-editor checkup-editor" role="dialog" aria-modal="true" aria-label="体检记录编辑" onSubmit={(event) => void submit(event)}>
        <header className="editor-head">
          <div>
            <span className="eyebrow">CHECKUP FILE</span>
            <h2>{initial ? "编辑体检记录" : "新增体检记录"}</h2>
            <p className="editor-subtitle">把检查单、报告和照片和那一天的体检信息收在一起。</p>
          </div>
          <button type="button" className="editor-close" onClick={onClose} disabled={busy} aria-label="关闭"><X size={18} /></button>
        </header>
        <div className="form-field"><label>资料类别<span className="optional">放在医院下面的哪类文件夹</span></label><div className="checkup-kind-tabs" role="group" aria-label="资料类别">{DOCUMENT_KINDS.map((kind) => <button type="button" key={kind.value} className={"checkup-kind-tab" + (recordKind === kind.value ? " active" : "")} aria-pressed={recordKind === kind.value} onClick={() => setRecordKind(kind.value)}>{kind.label}</button>)}</div></div>
        <div className="checkup-form-grid">
          <div className="form-field"><label htmlFor="checkup-date">体检日期</label><input id="checkup-date" type="date" value={checkupDate} required onChange={(e) => setCheckupDate(e.target.value)} /></div>
          <div className="form-field"><label htmlFor="checkup-type">类型<span className="optional">决定放在哪个文件夹</span></label><input id="checkup-type" list="checkup-type-options" maxLength={60} placeholder="例如：儿童保健体检" value={checkupType} onChange={(e) => setCheckupType(e.target.value)} /><datalist id="checkup-type-options">{TYPE_SUGGESTIONS.map((value) => <option key={value} value={value} />)}</datalist></div>
        </div>
        <div className="form-field"><label htmlFor="checkup-title">标题</label><input id="checkup-title" maxLength={120} placeholder="例如：3月龄体检、血常规复查" value={title} onChange={(e) => setTitle(e.target.value)} /></div>
        <div className="checkup-form-grid">
          <div className="form-field"><label htmlFor="checkup-hospital">医院<span className="optional">医院文件夹</span></label><input id="checkup-hospital" maxLength={80} placeholder="哪家医院" value={hospital} onChange={(e) => setHospital(e.target.value)} /></div>
          <div className="form-field"><label htmlFor="checkup-department">科室<span className="optional">选填</span></label><input id="checkup-department" maxLength={80} placeholder="例如：儿童保健科" value={department} onChange={(e) => setDepartment(e.target.value)} /></div>
        </div>
        <div className="form-field"><label htmlFor="checkup-notes">备注<span className="optional">选填</span></label><textarea id="checkup-notes" rows={2} maxLength={2000} placeholder="医生说了什么、下次复查时间…" value={notes} onChange={(e) => setNotes(e.target.value)} /></div>
        <div className="checkup-attachment-head"><div><strong>检查单与照片</strong><small>支持 PDF、图片、Word/Excel 文档、HEIC；单个 ≤ 20 MB</small></div><button type="button" className="btn btn-soft btn-small" onClick={() => void addFiles()} disabled={busy}>{picking ? <LoaderCircle size={15} className="spin" /> : <Upload size={15} />}{picking ? "正在导入…" : "添加附件"}</button></div>
        {files.length === 0 ? <p className="checkup-attachment-empty">还没有附件。也可以先只保存体检信息，稍后再添加。</p> : (
          <ul className="checkup-draft-files">{files.map((file) => <li key={file.sha256}><FileGlyph file={file} /><span><strong>{file.originalName}</strong><small>{formatBytes(file.sizeBytes)}</small></span><button type="button" className="checkup-remove-file" onClick={() => setFiles((current) => current.filter((item) => item.sha256 !== file.sha256))} disabled={busy} aria-label={"移除 " + file.originalName}><X size={15} /></button></li>)}</ul>
        )}
        {formError && <div className="inline-error" role="alert"><span>{formError}</span></div>}
        <div className="checkup-editor-foot"><button type="button" className="btn btn-ghost" onClick={onClose} disabled={saving}>取消</button><button type="submit" className="btn btn-primary" disabled={busy}>{saving ? <LoaderCircle size={16} className="spin" /> : <Plus size={16} />}{saving ? "正在保存…" : initial ? "保存修改" : "保存体检记录"}</button></div>
      </form>
    </div>
  );
}

function FolderTile({ name, caption, detail, onClick }: { name: string; caption: string; detail: string; onClick: () => void }) {
  return (
    <button type="button" className="checkup-folder-tile" onClick={onClick}>
      <span className="checkup-folder-icon"><FolderOpen size={31} strokeWidth={1.7} /></span>
      <span className="checkup-folder-copy"><strong>{name}</strong><small>{caption}</small><em>{detail}</em></span>
    </button>
  );
}


function fileExtension(name: string): string {
  const index = name.lastIndexOf(".");
  return index >= 0 ? name.slice(index + 1).toUpperCase().slice(0, 6) : "FILE";
}

/** A file-explorer style thumbnail: preview image above, file name below. */
function FileThumbnail({ file, record, onOpen }: { file: CheckupFileInfo; record: CheckupRecord | null; onOpen: (file: CheckupFileInfo) => void }) {
  const [url, setUrl] = useState<string | null>(null);
  const [failed, setFailed] = useState(false);
  const kind = fileKind(file);
  useEffect(() => {
    if (kind !== "image") return;
    let cancelled = false;
    let objectUrl: string | null = null;
    setUrl(null); setFailed(false);
    api.readCheckupFile(file.sha256).then((preview) => {
      const binary = atob(preview.dataBase64);
      const bytes = new Uint8Array(binary.length);
      for (let i = 0; i < binary.length; i += 1) bytes[i] = binary.charCodeAt(i);
      objectUrl = URL.createObjectURL(new Blob([bytes], { type: preview.mime }));
      if (cancelled) { URL.revokeObjectURL(objectUrl); return; }
      setUrl(objectUrl);
    }).catch(() => { if (!cancelled) setFailed(true); });
    return () => { cancelled = true; if (objectUrl) URL.revokeObjectURL(objectUrl); };
  }, [file.sha256, file.mime, kind]);
  return (
    <button type="button" className="checkup-thumb" onClick={() => onOpen(file)} title={file.originalName}>
      <span className={"checkup-thumb-visual" + (kind === "image" ? " is-image" : "")}>
        {kind === "image" ? (url ? <img src={url} alt={file.originalName} draggable={false} /> : failed ? <ImageIcon size={38} /> : <LoaderCircle size={22} className="spin" />) : (
          <><FileGlyph file={file} /><span className="checkup-thumb-ext">{fileExtension(file.originalName)}</span></>
        )}
      </span>
      <span className="checkup-thumb-name">{file.originalName}</span>
      {record && <span className="checkup-thumb-meta"><span>{displayDate(record.checkupDate)}</span><span>{record.department || "未填写科室"}</span></span>}
    </button>
  );
}

export function CheckupsPage({ baby, refreshKey }: { baby: Baby; refreshKey: number }) {
  const { notify } = useToast();
  const [records, setRecords] = useState<CheckupRecord[]>([]);
  const [loading, setLoading] = useState(true);
  const [loaded, setLoaded] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [reloadTick, setReloadTick] = useState(0);
  const [query, setQuery] = useState("");
  const [path, setPath] = useState<FolderPath>(EMPTY_PATH);
  const [editorTarget, setEditorTarget] = useState<CheckupRecord | "new" | null>(null);
  const [previewFile, setPreviewFile] = useState<CheckupFileInfo | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<CheckupRecord | null>(null);
  const [deleting, setDeleting] = useState(false);
  const [exportingSha, setExportingSha] = useState<string | null>(null);
  const [exportingAll, setExportingAll] = useState(false);
  const refreshList = () => setReloadTick((tick) => tick + 1);

  useEffect(() => {
    let cancelled = false;
    setLoading(true); setError(null);
    api.listCheckups().then((list) => { if (!cancelled) { setRecords(list); setLoaded(true); } })
      .catch((err) => { if (!cancelled) setError(errorMessage(err)); })
      .finally(() => { if (!cancelled) setLoading(false); });
    return () => { cancelled = true; };
  }, [refreshKey, reloadTick]);

  const searching = query.trim().length > 0;
  const fileCount = records.reduce((total, record) => total + record.files.length, 0);
  const searchResults = useMemo(() => {
    const needle = query.trim().toLowerCase();
    if (!needle) return [];
    return records.filter((record) => [record.title, kindLabel(recordKindKey(record)), record.checkupType, record.hospital, record.department, record.notes, ...record.files.map((file) => file.originalName)].join(" ").toLowerCase().includes(needle));
  }, [records, query]);
  // Folder hierarchy: hospital → document kind (病历/检查报告) → checkup type → title → files.
  const hospitalGroups = useMemo(() => {
    const map = new Map<string, CheckupRecord[]>();
    for (const record of records) { const key = recordHospital(record); map.set(key, [...(map.get(key) ?? []), record]); }
    return Array.from(map.entries()).map(([name, list]) => ({ ...folderSummary(list), name })).sort((a, b) => b.latest.localeCompare(a.latest) || a.name.localeCompare(b.name));
  }, [records]);
  const kindGroups = useMemo(() => {
    if (!path.hospital) return [];
    const map = new Map<string, CheckupRecord[]>();
    for (const record of records) { if (recordHospital(record) === path.hospital) { const key = recordKindKey(record); map.set(key, [...(map.get(key) ?? []), record]); } }
    return Array.from(map.entries()).map(([name, list]) => ({ ...folderSummary(list), name })).sort((a, b) => b.latest.localeCompare(a.latest) || kindLabel(a.name).localeCompare(kindLabel(b.name)));
  }, [records, path.hospital]);
  const typeGroups = useMemo(() => {
    if (!path.hospital || !path.kind) return [];
    const map = new Map<string, CheckupRecord[]>();
    for (const record of records) { if (recordHospital(record) === path.hospital && recordKindKey(record) === path.kind) { const key = recordType(record); map.set(key, [...(map.get(key) ?? []), record]); } }
    return Array.from(map.entries()).map(([name, list]) => ({ ...folderSummary(list), name })).sort((a, b) => b.latest.localeCompare(a.latest) || a.name.localeCompare(b.name));
  }, [records, path.hospital, path.kind]);
  // Same hospital + kind + type + title => one folder with merged attachments.
  const titleGroups = useMemo(() => {
    if (!path.type || !path.hospital || !path.kind) return [];
    const map = new Map<string, { key: string; title: string; records: CheckupRecord[]; files: CheckupFileInfo[]; latest: string }>();
    for (const record of records) {
      if (recordType(record) !== path.type || recordHospital(record) !== path.hospital || recordKindKey(record) !== path.kind) continue;
      const key = recordTitleKey(record);
      let group = map.get(key);
      if (!group) { group = { key, title: record.title.trim(), records: [], files: [], latest: "" }; map.set(key, group); }
      group.records.push(record);
      if (record.checkupDate > group.latest) group.latest = record.checkupDate;
    }
    for (const group of map.values()) {
      const seen = new Set<string>();
      for (const record of group.records) for (const file of record.files) {
        if (seen.has(file.sha256)) continue;
        seen.add(file.sha256); group.files.push(file);
      }
      group.records.sort((a, b) => b.checkupDate.localeCompare(a.checkupDate) || b.id - a.id);
    }
    return Array.from(map.values()).sort((a, b) => b.latest.localeCompare(a.latest) || a.title.localeCompare(b.title));
  }, [records, path.type, path.hospital, path.kind]);
  const currentGroup = path.title === null ? null : titleGroups.find((group) => group.key === path.title) ?? null;
  const previewRecord = previewFile && currentGroup ? currentGroup.records.find((record) => record.id === previewFile.checkupId) ?? null : null;

  async function exportFile(file: { sha256: string; originalName: string }) {
    if (exportingSha) return;
    setExportingSha(file.sha256);
    try {
      const selected = await saveFileDialog({ title: "导出体检附件", defaultPath: file.originalName });
      if (typeof selected !== "string") return;
      await api.exportCheckupFile(file.sha256, selected);
      notify("附件已导出：" + selected);
    } catch (err) { notify(errorMessage(err), "error"); }
    finally { setExportingSha(null); }
  }

  async function exportAll() {
    if (exportingAll) return;
    setExportingAll(true);
    try {
      const selected = await saveFileDialog({ title: "导出全部体检档案", defaultPath: "体检档案-" + baby.name + "-" + todayKey() + ".zip", filters: [{ name: "体检档案 ZIP 压缩包", extensions: ["zip"] }] });
      if (typeof selected !== "string") return;
      const destination = selected.toLowerCase().endsWith(".zip") ? selected : selected + ".zip";
      const [recordCount, files] = await api.exportCheckupsZip(destination);
      notify("已导出 " + recordCount + " 次体检、" + files + " 个附件到 " + destination);
    } catch (err) { notify(errorMessage(err), "error"); }
    finally { setExportingAll(false); }
  }

  async function confirmDelete() {
    if (!deleteTarget || deleting) return;
    setDeleting(true);
    try {
      const siblings = titleGroups.some((group) => group.key === path.title && group.records.some((record) => record.id !== deleteTarget.id));
      await api.deleteCheckup(deleteTarget.id); notify("体检记录已删除");
      setDeleteTarget(null); setPath(siblings ? { ...path } : { ...path, title: null }); refreshList();
    } catch (err) { notify(errorMessage(err), "error"); }
    finally { setDeleting(false); }
  }

  function openFolder(next: Partial<FolderPath>) { setPath({ ...EMPTY_PATH, ...path, ...next }); setQuery(""); }
  function showSearchRecord(record: CheckupRecord) { setQuery(""); setPath({ ...EMPTY_PATH, hospital: recordHospital(record), kind: recordKindKey(record), type: recordType(record), title: recordTitleKey(record) }); }

  const defaultKind: RecordKind = path.kind === "medical_record" ? "medical_record" : "exam_report";
  const defaultType = path.type && path.type !== UNTYPED ? path.type : "";
  const defaultHospital = path.hospital && path.hospital !== UNSET_HOSPITAL ? path.hospital : "";

  return (
    <div className="page checkups-page">
      <header className="page-head checkups-head">
        <div className="page-head-copy"><span className="eyebrow">HEALTH ARCHIVE</span><h1>体检档案</h1><p className="page-sub">按「医院 → 资料类别 → 类型 → 体检标题」浏览；资料类别分为「病历」和「检查报告」，同医院、同类别、同类型、同标题的记录会合并成一个文件夹，附件合并展示。</p></div>
        <div className="head-actions">
          <span className="head-chip"><FileText size={15} />{records.length} 次体检 · {fileCount} 个附件</span>
          <button type="button" className="btn btn-soft" onClick={() => void exportAll()} disabled={records.length === 0 || exportingAll}>{exportingAll ? <LoaderCircle size={16} className="spin" /> : <Download size={16} />}导出全部 ZIP</button>
          <button type="button" className="btn btn-primary" onClick={() => setEditorTarget("new")}><Plus size={17} />新增体检记录</button>
        </div>
      </header>
      {error && <div className="inline-error" role="alert"><span>体检档案暂时没有加载出来：{error}</span><button type="button" className="btn btn-small btn-ghost" onClick={refreshList}><RefreshCw size={14} />重试</button></div>}
      {loading && !loaded ? <LoadingBlock label="正在打开体检档案文件夹…" /> : records.length === 0 ? (
        <section className="card checkups-empty-card"><EmptyState icon={<FileText size={32} />} title="还没有体检档案" description="先把第一次体检记下来：选好医院、资料类别（病历/检查报告）、类型和标题后，它会自动出现在对应文件夹里。" action={<button type="button" className="btn btn-soft" onClick={() => setEditorTarget("new")}><Plus size={16} />添加第一次体检记录</button>} /></section>
      ) : (
        <>
          <section className="card checkups-browser">
            <div className="checkups-browser-bar">
              <nav className="checkup-breadcrumb" aria-label="体检档案文件夹路径">
                <button type="button" onClick={() => { setPath(EMPTY_PATH); setQuery(""); }}><Folder size={16} />全部体检</button>
                {path.hospital && <><span>/</span><button type="button" onClick={() => openFolder({ kind: null, type: null, title: null })}>{path.hospital}</button></>}
                {path.kind && <><span>/</span><button type="button" onClick={() => openFolder({ type: null, title: null })}>{kindLabel(path.kind)}</button></>}
                {path.type && <><span>/</span><button type="button" onClick={() => openFolder({ title: null })}>{path.type}</button></>}
                {currentGroup && <><span>/</span><strong>{currentGroup.title}</strong></>}
              </nav>
              <div className="checkups-browser-tools">
                <input type="search" placeholder="搜索体检标题、医院或文件名…" value={query} onChange={(event) => setQuery(event.target.value)} aria-label="搜索体检档案" />
                <button type="button" className="btn btn-ghost btn-small" onClick={refreshList} disabled={loading}><RefreshCw size={14} className={loading ? "spin" : undefined} />刷新</button>
              </div>
            </div>
            {!searching && !currentGroup && (
              <div className="checkup-folder-grid checkup-folder-stage">
                {path.hospital === null && hospitalGroups.map((group) => (
                  <FolderTile key={group.name} name={group.name} caption={group.visits + " 次体检 · " + group.types + " 个类型"} detail={group.files + " 个附件 · 最近 " + displayDate(group.latest)} onClick={() => openFolder({ hospital: group.name, kind: null, type: null, title: null })} />
                ))}
                {path.hospital !== null && path.kind === null && kindGroups.map((group) => (
                  <FolderTile key={group.name} name={kindLabel(group.name)} caption={group.visits + " 次记录"} detail={group.files + " 个附件 · 最近 " + displayDate(group.latest)} onClick={() => openFolder({ kind: group.name, type: null, title: null })} />
                ))}
                {path.hospital !== null && path.kind !== null && path.type === null && typeGroups.map((group) => (
                  <FolderTile key={group.name} name={group.name} caption={group.visits + " 次体检"} detail={group.files + " 个附件 · 最近 " + displayDate(group.latest)} onClick={() => openFolder({ type: group.name, title: null })} />
                ))}
                {path.type !== null && path.hospital !== null && path.kind !== null && titleGroups.map((group) => (
                  <FolderTile key={group.key} name={group.title} caption={(group.records.length > 1 ? group.records.length + " 条记录 · 已合并附件 · " : "") + "最近 " + displayDate(group.latest)} detail={group.files.length + " 个附件"} onClick={() => openFolder({ title: group.key })} />
                ))}
                {!loading && path.hospital !== null && path.kind === null && kindGroups.length === 0 && <p className="checkup-browser-empty">这个医院文件夹下还没有资料类别。</p>}
                {!loading && path.hospital !== null && path.kind !== null && path.type === null && typeGroups.length === 0 && <p className="checkup-browser-empty">这个资料类别下还没有体检类型。</p>}
                {!loading && path.type !== null && path.hospital !== null && path.kind !== null && titleGroups.length === 0 && <p className="checkup-browser-empty">这个资料类别/类型文件夹下还没有体检记录。</p>}
              </div>
            )}
            {!searching && path.title !== null && !currentGroup && (
              <div className="checkup-browser-empty"><p>找不到这组体检记录了，它可能已经被删除或正在同步。</p><button type="button" className="btn btn-soft btn-small" onClick={() => setPath(EMPTY_PATH)}>返回全部体检</button></div>
            )}
            {!searching && currentGroup && (
              <div className="checkup-record-detail">
                {currentGroup.files.length === 0 ? (
                  <div className="checkup-empty-detail">
                    <p className="checkup-no-files">这个文件夹还没有附件。</p>
                    {currentGroup.records.map((record) => <button type="button" key={record.id} className="btn btn-soft btn-small" onClick={() => setEditorTarget(record)}><Pencil size={14} />{currentGroup.records.length === 1 ? "编辑记录并添加附件" : "编辑 " + displayDate(record.checkupDate) + " 的记录"}</button>)}
                  </div>
                ) : (
                  <div className="checkup-thumb-grid">
                    {currentGroup.files.map((file) => {
                      const owner = currentGroup.records.find((record) => record.id === file.checkupId) ?? null;
                      return <FileThumbnail key={file.sha256} file={file} record={owner} onOpen={setPreviewFile} />;
                    })}
                  </div>
                )}
              </div>
            )}
          </section>
          {searching && (
            <section className="card checkup-search-results">
              <div className="checkup-search-head"><strong>搜索「{query.trim()}」</strong><span>共 {searchResults.length} 条体检记录</span></div>
              {searchResults.length === 0 ? <p className="checkup-browser-empty">没有找到匹配的体检记录或文件名，换个关键词试试。</p> : (
                <div className="checkup-search-list">
                  {searchResults.map((record) => (
                    <button type="button" className="checkup-search-item" key={record.id} onClick={() => showSearchRecord(record)}>
                      <FileText size={18} />
                      <span><strong>{record.title}</strong><small>{kindLabel(recordKindKey(record))} / {recordType(record)} / {recordHospital(record)} · {displayDate(record.checkupDate)} · {record.files.length} 个附件</small>{record.files.length > 0 && <em>{record.files.map((file) => file.originalName).join("、")}</em>}</span>
                    </button>
                  ))}
                </div>
              )}
            </section>
          )}
        </>
      )}
      {editorTarget && <CheckupEditor key={editorTarget === "new" ? "new" : editorTarget.id} initial={editorTarget === "new" ? null : editorTarget} defaultKind={defaultKind} defaultType={defaultType} defaultHospital={defaultHospital} onClose={() => setEditorTarget(null)} onSaved={(saved) => { setEditorTarget(null); setPath({ hospital: recordHospital(saved), kind: recordKindKey(saved), type: recordType(saved), title: recordTitleKey(saved) }); refreshList(); }} />}
      {previewFile && <PreviewModal file={previewFile} record={previewRecord} onClose={() => setPreviewFile(null)} onExport={() => void exportFile(previewFile)} onEdit={() => { if (previewRecord) { setPreviewFile(null); setEditorTarget(previewRecord); } }} onDelete={() => { if (previewRecord) { setPreviewFile(null); setDeleteTarget(previewRecord); } }} exporting={exportingSha !== null} />}

      <ConfirmDialog open={Boolean(deleteTarget)} title="删除这次体检记录？" description={<div><p>将删除这次体检记录及其 {deleteTarget?.files.length ?? 0} 个附件的关联：</p><div className="confirm-record-summary">{deleteTarget?.title}</div><p>原始附件文件会先保留在本机附件库中；删除后无法在 App 内恢复这条记录。</p></div>} confirmLabel="删除体检记录" cancelLabel="保留记录" danger busy={deleting} onCancel={() => { if (!deleting) setDeleteTarget(null); }} onConfirm={() => void confirmDelete()} />
    </div>
  );
}
