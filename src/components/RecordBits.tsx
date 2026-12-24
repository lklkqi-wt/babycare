import { Pencil, Trash2 } from "lucide-react";
import type { CareRecord, RecordKind } from "../types";
import { formatClock, formatNumber, formatShortDateTime } from "../lib/date";
import { KindGlyph, cx } from "./ui";

export const KIND_META: Record<RecordKind, { label: string; plural: string; tone: string }> = {
  growth: { label: "生长", plural: "生长记录", tone: "peach" },
  feeding: { label: "喂养", plural: "喂养记录", tone: "sun" },
  diaper: { label: "大小便", plural: "大小便记录", tone: "mint" },
  medication: { label: "用药", plural: "用药记录", tone: "lilac" },
};

export function growthPrimaryGlyph(record: Pick<CareRecord, "weightKg" | "heightCm">): string {
  if (record.weightKg == null && record.heightCm != null) return "height";
  return "weight";
}

export function recordGlyph(record: CareRecord): string {
  if (record.kind === "growth") return growthPrimaryGlyph(record);
  return record.kind;
}

export function recordTitle(record: CareRecord): string {
  switch (record.kind) {
    case "growth": {
      const parts: string[] = [];
      if (record.weightKg != null) parts.push(`体重 ${formatNumber(record.weightKg, 2)} kg`);
      if (record.heightCm != null) parts.push(`身高 ${formatNumber(record.heightCm, 1)} cm`);
      return parts.join(" · ");
    }
    case "feeding": {
      const parts: string[] = [];
      const amount = record.amountMl ?? 0;
      const nurse = record.nurseMin ?? 0;
      if (amount > 0) parts.push(`奶量 ${formatNumber(amount, 1)} ml`);
      if (nurse > 0) {
        parts.push(`亲喂 ${formatNumber(nurse, 1)} min`);
        if (record.side === "left") parts.push("左侧");
        else if (record.side === "right") parts.push("右侧");
        else if (record.side === "both") parts.push("双侧");
      }
      if (parts.length === 0) return record.note.trim() || "亲喂";
      return parts.join(" · ");
    }
    case "diaper": {
      const parts: string[] = [];
      if ((record.peeCount ?? 0) > 0) parts.push(`小便 ${record.peeCount} 次`);
      if ((record.poopCount ?? 0) > 0) parts.push(`大便 ${record.poopCount} 次`);
      return parts.length ? parts.join(" · ") : "大小便 0 次";
    }
    case "medication":
      return `${record.medName ?? "用药"}${record.dose ? ` · ${record.dose}` : ""}`;
  }
}

export function growthDeltas(records: CareRecord[]) {
  const weights = records.filter((record) => record.weightKg != null);
  const heights = records.filter((record) => record.heightCm != null);
  const latestWeight = weights.length ? weights[weights.length - 1] : null;
  const prevWeight = weights.length > 1 ? weights[weights.length - 2] : null;
  const latestHeight = heights.length ? heights[heights.length - 1] : null;
  const prevHeight = heights.length > 1 ? heights[heights.length - 2] : null;
  return {
    latestWeight,
    weightDelta: latestWeight && prevWeight ? (latestWeight.weightKg as number) - (prevWeight.weightKg as number) : null,
    latestHeight,
    heightDelta: latestHeight && prevHeight ? (latestHeight.heightCm as number) - (prevHeight.heightCm as number) : null,
  };
}

export function RecordRow({
  record,
  onEdit,
  onDelete,
  showDate = false,
}: {
  record: CareRecord;
  onEdit?: (record: CareRecord) => void;
  onDelete?: (record: CareRecord) => void;
  showDate?: boolean;
}) {
  const tone = KIND_META[record.kind].tone;
  return (
    <div className="record-row">
      <div className="record-time">{showDate ? formatShortDateTime(record.recordedAt) : formatClock(record.recordedAt)}</div>
      <div className={cx("record-icon", `tone-${tone}`)}>
        <KindGlyph kind={recordGlyph(record)} size={21} />
      </div>
      <div className="record-body">
        <div className="record-title-line">
          <span className="record-title">{recordTitle(record)}</span>
          {record.source === "qq" && <span className="source-badge">来自 QQ</span>}
        </div>
        {record.note && <p className="record-note">{record.note}</p>}
      </div>
      {(onEdit || onDelete) && (
        <div className="record-actions">
          {onEdit && (
            <button type="button" className="icon-button" onClick={() => onEdit(record)} aria-label="编辑记录" title="编辑">
              <Pencil size={16} />
            </button>
          )}
          {onDelete && (
            <button type="button" className="icon-button danger" onClick={() => onDelete(record)} aria-label="删除记录" title="删除">
              <Trash2 size={16} />
            </button>
          )}
        </div>
      )}
    </div>
  );
}
