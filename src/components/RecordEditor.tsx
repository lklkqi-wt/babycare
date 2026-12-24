import { useEffect, useState, type FormEvent } from "react";
import { CircleAlert, LoaderCircle, Minus, Plus, X } from "lucide-react";
import type { CareRecord, EditorState, FeedingSide, RecordInput, RecordKind } from "../types";
import { api, errorMessage } from "../lib/api";
import {
  combineLocalDateTime,
  formatMonthDay,
  nowTimeKey,
  splitLocalDateTime,
  todayKey,
} from "../lib/date";
import { KindGlyph, cx, useToast } from "./ui";

const KIND_OPTIONS: Array<{ kind: RecordKind; label: string; glyph: string }> = [
  { kind: "growth", label: "身高体重", glyph: "growth" },
  { kind: "feeding", label: "喂养", glyph: "feeding" },
  { kind: "diaper", label: "大小便", glyph: "diaper" },
  { kind: "medication", label: "用药", glyph: "medication" },
];

const AMOUNT_PRESETS = [60, 90, 120, 150, 180, 210, 240];
const SIDE_OPTIONS: Array<{ value: FeedingSide; label: string }> = [
  { value: "left", label: "左侧" },
  { value: "right", label: "右侧" },
  { value: "both", label: "双侧" },
];

function toNumberOrNull(value: string): number | null {
  if (value.trim() === "") return null;
  const parsed = Number(value);
  return Number.isFinite(parsed) ? parsed : null;
}

export function RecordEditor({
  editor,
  onClose,
  onSaved,
}: {
  editor: EditorState;
  onClose: () => void;
  onSaved: (record: CareRecord, wasEdit: boolean) => void;
}) {
  const { notify } = useToast();
  const editing = editor.mode === "edit" ? editor.record : null;
  const initialKind: RecordKind = editor.mode === "edit" ? editor.record.kind : editor.kind;
  const focus = editor.mode === "create" ? editor.focus : undefined;

  const [kind, setKind] = useState<RecordKind>(initialKind);
  const initialMoment = editing ? splitLocalDateTime(editing.recordedAt) : null;
  const [date, setDate] = useState(initialMoment?.date ?? (editor.mode === "create" ? editor.date ?? todayKey() : todayKey()));
  const [time, setTime] = useState(initialMoment?.time ?? nowTimeKey());
  const [weight, setWeight] = useState(editing?.weightKg != null ? String(editing.weightKg) : "");
  const [height, setHeight] = useState(editing?.heightCm != null ? String(editing.heightCm) : "");
  const [amount, setAmount] = useState(editing?.amountMl != null && editing.amountMl > 0 ? String(editing.amountMl) : "");
  const [nurseMin, setNurseMin] = useState(editing?.nurseMin != null ? String(editing.nurseMin) : "");
  const [side, setSide] = useState<FeedingSide | "">(editing?.side ?? "");
  const [pee, setPee] = useState(editing?.peeCount ?? (initialKind === "diaper" && focus === "poop" ? 0 : 1));
  const [poop, setPoop] = useState(editing?.poopCount ?? (initialKind === "diaper" && focus === "pee" ? 0 : 1));
  const [medName, setMedName] = useState(editing?.medName ?? "");
  const [dose, setDose] = useState(editing?.dose ?? "");
  const [note, setNote] = useState(editing?.note ?? "");
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    const listener = (event: KeyboardEvent) => {
      if (event.key === "Escape" && !saving) onClose();
    };
    window.addEventListener("keydown", listener);
    const previousOverflow = document.body.style.overflow;
    document.body.style.overflow = "hidden";
    return () => {
      window.removeEventListener("keydown", listener);
      document.body.style.overflow = previousOverflow;
    };
  }, [onClose, saving]);

  const handleSubmit = async (event: FormEvent) => {
    event.preventDefault();
    if (saving) return;
    setError(null);

    if (!date || !time) {
      setError("请选择记录发生的日期和时间。");
      return;
    }
    const parsedWeight = toNumberOrNull(weight);
    const parsedHeight = toNumberOrNull(height);
    const parsedAmount = toNumberOrNull(amount);
    const parsedNurse = toNumberOrNull(nurseMin);

    if (kind === "growth" && parsedWeight === null && parsedHeight === null) {
      setError("请至少填写体重或身高中的一项。");
      return;
    }
    if (kind === "growth" && weight.trim() !== "" && parsedWeight === null) {
      setError("体重需要填写为数字，例如 7.52。");
      return;
    }
    if (kind === "growth" && height.trim() !== "" && parsedHeight === null) {
      setError("身高需要填写为数字，例如 65.3。");
      return;
    }
    if (kind === "feeding") {
      if (amount.trim() !== "" && parsedAmount === null) {
        setError("奶量需要填写为数字，例如 120；只记亲喂可以把奶量留空。");
        return;
      }
      if (parsedAmount !== null && parsedAmount <= 0) {
        setError("奶量需要大于 0 ml；没有瓶喂奶请把奶量留空。");
        return;
      }
      if (nurseMin.trim() !== "" && parsedNurse === null) {
        setError("亲喂时长需要填写为数字，例如 10，单位是分钟。");
        return;
      }
      if (parsedNurse !== null && parsedNurse <= 0) {
        setError("亲喂时长需要大于 0 分钟；没有亲喂请留空。");
        return;
      }
      if (parsedNurse !== null && parsedNurse > 1440) {
        setError("亲喂时长不能超过 1440 分钟（一天）。");
        return;
      }
      if ((parsedAmount === null || parsedAmount <= 0) && (parsedNurse === null || parsedNurse <= 0)) {
        setError("请至少填写瓶喂奶量或亲喂时长中的一项。");
        return;
      }
    }
    if (kind === "diaper" && pee + poop <= 0) {
      setError("请至少填写小便或大便次数中的一项。");
      return;
    }
    if (kind === "medication" && !medName.trim()) {
      setError("请填写药品名称，例如 维生素D3。");
      return;
    }

    const input: RecordInput = {
      id: editing?.id ?? null,
      kind,
      recordedAt: combineLocalDateTime(date, time),
      weightKg: kind === "growth" ? parsedWeight : null,
      heightCm: kind === "growth" ? parsedHeight : null,
      amountMl: kind === "feeding" && parsedAmount !== null && parsedAmount > 0 ? parsedAmount : null,
      nurseMin: kind === "feeding" && parsedNurse !== null && parsedNurse > 0 ? parsedNurse : null,
      side: kind === "feeding" && parsedNurse !== null && parsedNurse > 0 && side !== "" ? side : null,
      peeCount: kind === "diaper" ? pee : null,
      poopCount: kind === "diaper" ? poop : null,
      medName: kind === "medication" ? medName.trim() : null,
      dose: kind === "medication" ? dose.trim() : null,
      note: note.trim(),
    };

    setSaving(true);
    try {
      const saved = await api.saveRecord(input);
      notify(editing ? "记录已更新" : "已为宝宝记下这一笔");
      onSaved(saved, Boolean(editing));
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setSaving(false);
    }
  };

  const title = editing ? "编辑这条记录" : "记一笔成长";

  return (
    <div
      className="modal-backdrop editor-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget && !saving) onClose();
      }}
    >
      <div className="record-editor" role="dialog" aria-modal="true" aria-labelledby="record-editor-title">
        <header className="editor-head">
          <div>
            <span className="eyebrow">LITTLE MOMENT</span>
            <h2 id="record-editor-title">{title}</h2>
            <p className="editor-subtitle">{editing ? "修改后会同步更新当天的统计。" : "每一笔小小的记录，都是长大的证据。"}</p>
          </div>
          <button type="button" className="icon-button editor-close" onClick={onClose} disabled={saving} aria-label="关闭记录窗口">
            <X size={19} />
          </button>
        </header>

        {editing ? (
          <div className="editor-kind-fixed">
            <span className={`mini-kind-icon tone-${kind === "growth" ? "peach" : kind === "feeding" ? "sun" : kind === "diaper" ? "mint" : "lilac"}`}>
              <KindGlyph kind={kind === "growth" ? (editing.weightKg == null ? "height" : "weight") : kind} size={18} />
            </span>
            <span>正在编辑：{KIND_OPTIONS.find((item) => item.kind === kind)?.label}</span>
            <span className="editor-kind-tip">记录类型不可修改</span>
          </div>
        ) : (
          <div className="editor-kind-tabs" role="tablist" aria-label="记录类型">
            {KIND_OPTIONS.map((item) => (
              <button
                key={item.kind}
                type="button"
                role="tab"
                aria-selected={kind === item.kind}
                className={cx("editor-kind-tab", kind === item.kind && "active", `tone-${item.kind === "growth" ? "peach" : item.kind === "feeding" ? "sun" : item.kind === "diaper" ? "mint" : "lilac"}`)}
                onClick={() => {
                  setKind(item.kind);
                  setError(null);
                }}
              >
                <span className="mini-kind-icon">
                  <KindGlyph kind={item.glyph} size={18} />
                </span>
                {item.label}
              </button>
            ))}
          </div>
        )}

        <form className="editor-form" onSubmit={handleSubmit}>
          <div className="editor-fields">
            {kind === "growth" && (
              <div className="measure-grid">
                <div className="measure-box">
                  <label htmlFor="editor-weight">体重 <span>kg</span></label>
                  <div className="measure-input">
                    <input
                      id="editor-weight"
                      type="number"
                      inputMode="decimal"
                      step="any"
                      min="0.1"
                      max="300"
                      placeholder="7.52"
                      value={weight}
                      onChange={(event) => setWeight(event.target.value)}
                      autoFocus={focus === "weight" || (!focus && editing?.weightKg != null)}
                    />
                    <span>kg</span>
                  </div>
                </div>
                <div className="measure-box lilac">
                  <label htmlFor="editor-height">身高 <span>cm</span></label>
                  <div className="measure-input">
                    <input
                      id="editor-height"
                      type="number"
                      inputMode="decimal"
                      step="any"
                      min="10"
                      max="250"
                      placeholder="65.3"
                      value={height}
                      onChange={(event) => setHeight(event.target.value)}
                      autoFocus={focus === "height" || (editor?.mode === "edit" && editing?.weightKg == null && editing?.heightCm != null)}
                    />
                    <span>cm</span>
                  </div>
                </div>
              </div>
            )}

            {kind === "feeding" && (
              <div className="feeding-fields">
                <div className="feeding-duo">
                  <div className="feeding-input-row">
                    <label htmlFor="editor-amount">瓶喂奶量 <span className="optional">选填</span></label>
                    <div className="measure-input feeding-amount">
                      <input
                        id="editor-amount"
                        type="number"
                        inputMode="decimal"
                        step="any"
                        min="0.5"
                        max="5000"
                        placeholder="180"
                        value={amount}
                        onChange={(event) => setAmount(event.target.value)}
                        autoFocus={!focus && (editing ? editing.kind === "feeding" : initialKind === "feeding")}
                      />
                      <span>ml</span>
                    </div>
                  </div>
                  <div className="feeding-input-row feeding-nurse-row">
                    <label htmlFor="editor-nurse">亲喂时长 <span className="optional">选填</span></label>
                    <div className="measure-input feeding-amount">
                      <input
                        id="editor-nurse"
                        type="number"
                        inputMode="decimal"
                        step="any"
                        min="0.5"
                        max="1440"
                        placeholder="10"
                        value={nurseMin}
                        onChange={(event) => setNurseMin(event.target.value)}
                        autoFocus={focus === "nurse"}
                      />
                      <span>min</span>
                    </div>
                  </div>
                </div>
                <div className="preset-row" aria-label="常用奶量">
                  {AMOUNT_PRESETS.map((preset) => (
                    <button
                      key={preset}
                      type="button"
                      className={cx("preset-chip", amount !== "" && Number(amount) === preset && "active")}
                      onClick={() => setAmount(String(preset))}
                    >
                      {preset}
                      <small>ml</small>
                    </button>
                  ))}
                </div>
                <div className="feeding-side-row">
                  <div className="feeding-side-label">
                    <span>亲喂侧别</span>
                    <small>选填 · 记下这次喂了哪侧</small>
                  </div>
                  <div className="feeding-side-options" role="group" aria-label="亲喂侧别">
                    {SIDE_OPTIONS.map((option) => (
                      <button
                        key={option.value}
                        type="button"
                        className={cx("side-chip", side === option.value && "active")}
                        aria-pressed={side === option.value}
                        onClick={() => setSide((current) => (current === option.value ? "" : option.value))}
                      >
                        {option.label}
                      </button>
                    ))}
                  </div>
                </div>
                <p className="feeding-hint">可以只记瓶喂奶量、只记亲喂时长，或两者同记。亲喂时长单位是 min（分钟）。</p>
              </div>
            )}

            {kind === "diaper" && (
              <div className="diaper-editor">
                <div className="diaper-editor-head">
                  <span>今天一共换了多少次？</span>
                  <small>按当日累计填写也可以</small>
                </div>
                <div className="diaper-counter-grid">
                  <Counter
                    label="小便"
                    hint="嘘嘘"
                    glyph="pee"
                    tone="mint"
                    value={pee}
                    onChange={setPee}
                    autoFocus={focus === "pee"}
                  />
                  <Counter
                    label="大便"
                    hint="便便"
                    glyph="poop"
                    tone="sun"
                    value={poop}
                    onChange={setPoop}
                    autoFocus={focus === "poop"}
                  />
                </div>
              </div>
            )}

            {kind === "medication" && (
              <div className="medication-fields">
                <div className="form-field">
                  <label htmlFor="editor-med-name">药品名称</label>
                  <input
                    id="editor-med-name"
                    className="text-input"
                    type="text"
                    maxLength={40}
                    placeholder="例如：维生素D3"
                    value={medName}
                    onChange={(event) => setMedName(event.target.value)}
                    autoFocus={!focus && (editing ? editing.kind === "medication" : initialKind === "medication")}
                  />
                </div>
                <div className="form-field">
                  <label htmlFor="editor-dose">剂量 <span className="optional">选填</span></label>
                  <input
                    id="editor-dose"
                    className="text-input"
                    type="text"
                    maxLength={40}
                    placeholder="例如：1 滴 / 0.5 ml"
                    value={dose}
                    onChange={(event) => setDose(event.target.value)}
                  />
                </div>
              </div>
            )}
          </div>

          <div className="editor-meta-grid">
            <div className="form-field">
              <label htmlFor="editor-date">日期</label>
              <input
                id="editor-date"
                className="text-input"
                type="date"
                max={todayKey()}
                value={date}
                onChange={(event) => setDate(event.target.value)}
              />
              <p className="field-hint">{date === todayKey() ? "今天" : formatMonthDay(date)}</p>
            </div>
            <div className="form-field">
              <label htmlFor="editor-time">时间</label>
              <input
                id="editor-time"
                className="text-input"
                type="time"
                value={time}
                onChange={(event) => setTime(event.target.value)}
              />
              <p className="field-hint">按实际发生的时间填写</p>
            </div>
          </div>

          <div className="form-field">
            <label htmlFor="editor-note">备注 <span className="optional">选填</span></label>
            <textarea
              id="editor-note"
              className="text-input text-area"
              rows={2}
              maxLength={200}
              placeholder="比如：配方奶、黄色软便、奶后服用…"
              value={note}
              onChange={(event) => setNote(event.target.value)}
            />
          </div>

          {error && (
            <div className="editor-error" role="alert">
              <CircleAlert size={17} />
              <span>{error}</span>
            </div>
          )}

          <footer className="editor-footer">
            <button type="button" className="btn btn-ghost" onClick={onClose} disabled={saving}>
              取消
            </button>
            <button type="submit" className="btn btn-primary btn-save" disabled={saving}>
              {saving && <LoaderCircle size={17} className="spin" />}
              {saving ? "正在保存…" : editing ? "保存修改" : "保存记录"}
            </button>
          </footer>
        </form>
      </div>
    </div>
  );
}

function Counter({
  label,
  hint,
  glyph,
  tone,
  value,
  onChange,
  autoFocus = false,
}: {
  label: string;
  hint: string;
  glyph: string;
  tone: "mint" | "sun";
  value: number;
  onChange: (value: number) => void;
  autoFocus?: boolean;
}) {
  return (
    <div className={`diaper-counter tone-${tone}`}>
      <div className="diaper-counter-label">
        <span className="mini-kind-icon">
          <KindGlyph kind={glyph} size={19} />
        </span>
        <div>
          <strong>{label}</strong>
          <small>{hint}次数</small>
        </div>
      </div>
      <div className="counter-controls">
        <button
          type="button"
          className="counter-button"
          onClick={() => onChange(Math.max(0, value - 1))}
          disabled={value <= 0}
          aria-label={`减少${label}次数`}
        >
          <Minus size={18} />
        </button>
        <span className="counter-value" aria-live="polite">
          {value}
          <small>次</small>
        </span>
        <button
          type="button"
          className="counter-button"
          onClick={() => onChange(Math.min(50, value + 1))}
          disabled={value >= 50}
          aria-label={`增加${label}次数`}
          autoFocus={autoFocus}
        >
          <Plus size={18} />
        </button>
      </div>
    </div>
  );
}
