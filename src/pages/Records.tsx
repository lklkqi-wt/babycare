import { useDeferredValue, useEffect, useMemo, useState } from "react";
import { CalendarDays, ChevronLeft, ChevronRight, NotebookText, Plus, RefreshCw, Search, X } from "lucide-react";
import type { Baby, CareRecord, EditorState, RecordKind } from "../types";
import { api, errorMessage } from "../lib/api";
import {
  addMonthKey,
  currentMonthKey,
  formatDateWithWeekday,
  formatMonthDay,
  formatMonthTitle,
  formatNumber,
  monthRange,
  parseDateKey,
  relativeDayLabel,
  todayKey,
} from "../lib/date";
import { EmptyState, KindGlyph, LoadingBlock, cx } from "../components/ui";
import { RecordRow } from "../components/RecordBits";

const KIND_FILTERS: Array<{ value: "all" | RecordKind; label: string; glyph?: string }> = [
  { value: "all", label: "全部" },
  { value: "growth", label: "生长", glyph: "weight" },
  { value: "feeding", label: "喂养", glyph: "feeding" },
  { value: "diaper", label: "大小便", glyph: "diaper" },
  { value: "medication", label: "用药", glyph: "medication" },
];

interface DayGroup {
  date: string;
  records: CareRecord[];
  milk: number;
  pee: number;
  poop: number;
  meds: number;
}

function groupRecords(records: CareRecord[]): DayGroup[] {
  const map = new Map<string, DayGroup>();
  for (const record of records) {
    const date = record.recordedAt.slice(0, 10);
    let group = map.get(date);
    if (!group) {
      group = { date, records: [], milk: 0, pee: 0, poop: 0, meds: 0 };
      map.set(date, group);
    }
    group.records.push(record);
    if (record.kind === "feeding") group.milk += record.amountMl ?? 0;
    if (record.kind === "diaper") {
      group.pee += record.peeCount ?? 0;
      group.poop += record.poopCount ?? 0;
    }
    if (record.kind === "medication") group.meds += 1;
  }
  return [...map.values()];
}

export function RecordsPage({
  baby,
  refreshKey,
  openEditor,
  onEditRecord,
  onDeleteRecord,
}: {
  baby: Baby;
  refreshKey: number;
  openEditor: (state: EditorState) => void;
  onEditRecord: (record: CareRecord) => void;
  onDeleteRecord: (record: CareRecord) => void;
}) {
  const today = todayKey();
  const currentMonth = currentMonthKey();
  const [kindFilter, setKindFilter] = useState<"all" | RecordKind>("all");
  const [month, setMonth] = useState(currentMonth);
  const [search, setSearch] = useState("");
  const deferredSearch = useDeferredValue(search);
  const [records, setRecords] = useState<CareRecord[]>([]);
  const [loading, setLoading] = useState(true);
  const [loaded, setLoaded] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [reloadTick, setReloadTick] = useState(0);

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setError(null);
    const range = monthRange(month);
    api
      .listRecords({
        kind: kindFilter === "all" ? null : kindFilter,
        startDate: range.start,
        endDate: range.end,
        search: deferredSearch.trim() || null,
      })
      .then((result) => {
        if (cancelled) return;
        setRecords(result);
        setLoaded(true);
      })
      .catch((err) => {
        if (!cancelled) setError(errorMessage(err));
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [month, kindFilter, deferredSearch, refreshKey, reloadTick]);

  const groups = useMemo(() => groupRecords(records), [records]);
  const hasFilters = kindFilter !== "all" || search.trim() !== "" || month !== currentMonth;
  const range = monthRange(month);
  const defaultAddDate = month === currentMonth ? today : range.start;

  const clearFilters = () => {
    setKindFilter("all");
    setSearch("");
    setMonth(currentMonth);
  };

  return (
    <div className="page records-page">
      <header className="page-head records-head">
        <div className="page-head-copy">
          <span className="eyebrow">MEMORY LANE</span>
          <h1>全部记录</h1>
          <p className="page-sub">每一天的点点滴滴，都在这里好好收藏。</p>
        </div>
        <div className="head-actions">
          <span className="head-chip">
            <NotebookText size={15} />
            {formatMonthTitle(month)} · {records.length} 条
          </span>
          <button
            type="button"
            className="btn btn-primary"
            onClick={() => openEditor({ mode: "create", kind: "feeding", date: defaultAddDate })}
          >
            <Plus size={17} />
            添加记录
          </button>
        </div>
      </header>

      {error && (
        <div className="inline-error" role="alert">
          <span>记录暂时没有加载出来：{error}</span>
          <button type="button" className="btn btn-small btn-ghost" onClick={() => setReloadTick((tick) => tick + 1)}>
            <RefreshCw size={14} />重试
          </button>
        </div>
      )}

      <section className="card records-controls">
        <div className="records-toolbar-top">
          <div className="kind-filter" role="tablist" aria-label="按记录类型筛选">
            {KIND_FILTERS.map((filter) => (
              <button
                key={filter.value}
                type="button"
                role="tab"
                aria-selected={kindFilter === filter.value}
                className={cx("kind-chip", kindFilter === filter.value && "active")}
                onClick={() => setKindFilter(filter.value)}
              >
                {filter.glyph && <KindGlyph kind={filter.glyph} size={15} />}
                {filter.label}
              </button>
            ))}
          </div>
          <div className="month-switcher">
            <button type="button" onClick={() => setMonth((current) => addMonthKey(current, -1))} aria-label="上个月">
              <ChevronLeft size={18} />
            </button>
            <span><CalendarDays size={15} />{formatMonthTitle(month)}</span>
            <button
              type="button"
              onClick={() => setMonth((current) => addMonthKey(current, 1))}
              disabled={month >= currentMonth}
              aria-label="下个月"
            >
              <ChevronRight size={18} />
            </button>
          </div>
        </div>
        <div className="records-toolbar-bottom">
          <div className="search-box">
            <Search size={17} />
            <input
              type="text"
              placeholder="搜索备注、药品名称…"
              value={search}
              onChange={(event) => setSearch(event.target.value)}
              aria-label="搜索记录"
            />
            {search && (
              <button type="button" className="search-clear" onClick={() => setSearch("")} aria-label="清空搜索">
                <X size={15} />
              </button>
            )}
          </div>
          <div className="records-result-meta">
            {loading && <span className="tiny-loading"><RefreshCw size={13} className="spin" />正在筛选…</span>}
            {hasFilters && (
              <button type="button" className="clear-filter-button" onClick={clearFilters}>
                清除筛选
              </button>
            )}
            <span>共 <strong>{records.length}</strong> 条记录</span>
          </div>
        </div>
      </section>

      {loading && !loaded ? (
        <LoadingBlock label="正在翻找这段时光…" />
      ) : records.length === 0 ? (
        <section className="card records-empty-card">
          <EmptyState
            icon={<NotebookText size={32} />}
            title={hasFilters ? "没有找到符合条件的记录" : "这个月还没有记录"}
            description={
              hasFilters
                ? "换一个关键词或月份看看，也许那段小日常就在旁边。"
                : `${baby.name} 的这个月还是一张白纸，写下第一笔吧。`
            }
            action={
              hasFilters ? (
                <button type="button" className="btn btn-soft" onClick={clearFilters}>清除筛选</button>
              ) : (
                <button
                  type="button"
                  className="btn btn-soft"
                  onClick={() => openEditor({ mode: "create", kind: "feeding", date: defaultAddDate })}
                >
                  <Plus size={16} />添加第一条记录
                </button>
              )
            }
          />
        </section>
      ) : (
        <div className={cx("records-groups", loading && "is-refreshing")}>
          {groups.map((group) => {
            const date = parseDateKey(group.date);
            return (
              <section className="records-day-group" key={group.date}>
                <header className="records-day-head">
                  <div className="records-day-title">
                    <span className="day-number">
                      <strong>{date.getDate()}</strong>
                      <small>{date.getMonth() + 1}月</small>
                    </span>
                    <div>
                      <h2>{formatDateWithWeekday(group.date, today)}</h2>
                      <span className="day-relative">{relativeDayLabel(group.date, today)} · {group.records.length} 条记录</span>
                    </div>
                  </div>
                  <div className="day-totals" aria-label="当日汇总">
                    <span>奶量 <strong>{formatNumber(group.milk, 1)}</strong> ml</span>
                    <span>小便 <strong>{group.pee}</strong> 次</span>
                    <span>大便 <strong>{group.poop}</strong> 次</span>
                    {group.meds > 0 && <span>用药 <strong>{group.meds}</strong> 次</span>}
                  </div>
                </header>
                <div className="card records-day-card">
                  {group.records.map((record) => (
                    <RecordRow key={record.id} record={record} onEdit={onEditRecord} onDelete={onDeleteRecord} />
                  ))}
                </div>
              </section>
            );
          })}
        </div>
      )}
    </div>
  );
}
