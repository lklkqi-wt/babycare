import { useEffect, useMemo, useState } from "react";
import {
  ArrowRight,
  ArrowUpRight,
  CalendarDays,
  ChevronLeft,
  ChevronRight,
  NotebookText,
  Plus,
  RefreshCw,
  Sprout,
} from "lucide-react";
import type { Baby, CareRecord, DailyPoint, DayData, EditorState, Page, RecordKind } from "../types";
import { api, errorMessage } from "../lib/api";
import {
  addDaysKey,
  ageParts,
  ageText,
  daysAgoKey,
  formatClock,
  formatDateWithWeekday,
  formatMonthDay,
  formatNumber,
  formatShortDateTime,
  greeting,
  relativeDayLabel,
  signedNumber,
  todayKey,
} from "../lib/date";
import { EmptyState, KindGlyph, LoadingBlock, cx } from "../components/ui";
import { RecordRow, growthDeltas, recordTitle } from "../components/RecordBits";

const QUICK_ACTIONS: Array<{
  label: string;
  kind: RecordKind;
  focus?: "weight" | "height" | "pee" | "poop" | "nurse";
  glyph: string;
  tone: string;
}> = [
  { label: "体重", kind: "growth", focus: "weight", glyph: "weight", tone: "peach" },
  { label: "身高", kind: "growth", focus: "height", glyph: "height", tone: "lilac" },
  { label: "奶量", kind: "feeding", glyph: "feeding", tone: "sun" },
  { label: "亲喂", kind: "feeding", focus: "nurse", glyph: "feeding", tone: "sun" },
  { label: "小便", kind: "diaper", focus: "pee", glyph: "pee", tone: "mint" },
  { label: "大便", kind: "diaper", focus: "poop", glyph: "poop", tone: "peach" },
  { label: "吃药", kind: "medication", glyph: "medication", tone: "lilac" },
];

type SummaryTone = "sun" | "mint" | "peach" | "lilac";

function SummaryCard({
  tone,
  kicker,
  label,
  value,
  unit,
  footer,
  delta,
}: {
  tone: SummaryTone;
  kicker: string;
  label: string;
  value: number;
  unit: string;
  footer: string;
  delta: number | null;
}) {
  const deltaText =
    delta == null
      ? null
      : Math.abs(delta) < 0.05
        ? "较前一天持平"
        : `较前一天 ${delta > 0 ? "+" : "−"}${formatNumber(Math.abs(delta), 1)} ${unit}`;
  return (
    <article className={cx("summary-card", `tone-${tone}`)}>
      <div className="summary-blob" />
      <div className="summary-top">
        <span className="summary-kicker">{kicker}</span>
        <span className="summary-icon">
          <KindGlyph kind={tone === "sun" ? "feeding" : tone === "mint" ? "pee" : tone === "peach" ? "poop" : "medication"} size={22} />
        </span>
      </div>
      <div className="summary-label">{label}</div>
      <div className="summary-value">
        {formatNumber(value, 1)}
        <span>{unit}</span>
      </div>
      <div className="summary-footer">
        <span className="summary-detail">{footer}</span>
        {deltaText && <span className="summary-delta">{deltaText}</span>}
      </div>
    </article>
  );
}

function WeightSparkline({ records }: { records: CareRecord[] }) {
  const weights = records.filter((record) => record.weightKg != null).slice(-9);
  if (weights.length < 2) {
    return (
      <div className="sparkline-placeholder">
        <span />
        <span />
        <span />
        <span />
        <span />
        <span />
      </div>
    );
  }
  const W = 300;
  const H = 64;
  const values = weights.map((record) => record.weightKg as number);
  const min = Math.min(...values);
  const max = Math.max(...values);
  const span = max - min || 1;
  const points = values.map((value, index) => {
    const x = 8 + (index / (values.length - 1)) * (W - 16);
    const y = 9 + (1 - (value - min) / span) * (H - 20);
    return { x, y };
  });
  const line = points.map((point, index) => `${index === 0 ? "M" : "L"} ${point.x.toFixed(1)} ${point.y.toFixed(1)}`).join(" ");
  const area = `${line} L ${points[points.length - 1].x.toFixed(1)} ${H} L ${points[0].x.toFixed(1)} ${H} Z`;
  return (
    <svg className="snapshot-spark" viewBox={`0 0 ${W} ${H}`} preserveAspectRatio="none" aria-hidden="true">
      <defs>
        <linearGradient id="snapshotArea" x1="0" y1="0" x2="0" y2="1">
          <stop offset="0%" stopColor="#F4C8A3" stopOpacity=".32" />
          <stop offset="100%" stopColor="#F4C8A3" stopOpacity="0" />
        </linearGradient>
      </defs>
      <path d={area} fill="url(#snapshotArea)" />
      <path d={line} fill="none" stroke="#F7D8BB" strokeWidth="3" strokeLinecap="round" strokeLinejoin="round" />
      {points.map((point, index) => (
        <circle key={index} cx={point.x} cy={point.y} r={index === points.length - 1 ? 4.2 : 2.8} fill={index === points.length - 1 ? "#F7D8BB" : "#1B5048"} stroke="#F7D8BB" strokeWidth="2" />
      ))}
    </svg>
  );
}


function formatElapsedLabel(elapsedMs: number): string {
  const minutes = Math.floor(Math.max(0, elapsedMs) / 60_000);
  if (minutes < 1) return "不到 1 分钟";
  const days = Math.floor(minutes / (24 * 60));
  const hours = Math.floor((minutes % (24 * 60)) / 60);
  const mins = minutes % 60;
  const parts: string[] = [];
  if (days > 0) parts.push(`${days} 天`);
  if (hours > 0) parts.push(`${hours} 小时`);
  if (mins > 0) parts.push(`${mins} 分钟`);
  return parts.join(" ");
}

function lastFeedingDetail(record: CareRecord): string {
  const title = recordTitle(record);
  const note = record.note.trim();
  if (!note) return title;
  if (note.includes(title)) return note;
  return `${title} · ${note}`;
}

export function Dashboard({
  baby,
  refreshKey,
  openEditor,
  onEditRecord,
  onDeleteRecord,
  onNavigate,
}: {
  baby: Baby;
  refreshKey: number;
  openEditor: (state: EditorState) => void;
  onEditRecord: (record: CareRecord) => void;
  onDeleteRecord: (record: CareRecord) => void;
  onNavigate: (page: Page) => void;
}) {
  const today = todayKey();
  const [date, setDate] = useState(today);
  const [data, setData] = useState<DayData | null>(null);
  const [series, setSeries] = useState<DailyPoint[]>([]);
  const [milkRangeDays, setMilkRangeDays] = useState<7 | 30>(7);
  const [growth, setGrowth] = useState<CareRecord[]>([]);
  const [lastFeeding, setLastFeeding] = useState<CareRecord | null>(null);
  const [clock, setClock] = useState(() => Date.now());
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [reloadTick, setReloadTick] = useState(0);

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setError(null);
    Promise.all([
      api.getDay(date),
      // Fetch one extra older day so the “近N天日均” can cover N completed days
      // without including today's still-in-progress intake.
      api.getDailySeries(daysAgoKey(milkRangeDays, date), date),
      api.getGrowthRecords(),
      api.getLastFeeding(),
    ])
      .then(([day, points, growthRecords, lastFeedingRecord]) => {
        if (cancelled) return;
        setData(day);
        setSeries(points);
        setGrowth(growthRecords);
        setLastFeeding(lastFeedingRecord);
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
  }, [date, refreshKey, reloadTick, milkRangeDays]);

  // Refresh the “time since last feeding” once a minute; the feeding record
  // list itself is refreshed by the app’s existing polling/refreshKey.
  useEffect(() => {
    const timer = window.setInterval(() => setClock(Date.now()), 15_000);
    return () => window.clearInterval(timer);
  }, []);

  const showInitialLoading = !data || data.date !== date;
  const isToday = date === today;
  const summary = data?.summary;
  const records = data?.records ?? [];
  const age = ageParts(baby.birthday, date);
  const previous = series.length >= 2 ? series[series.length - 2] : null;
  const meals = useMemo(() => records.filter((record) => record.kind === "medication"), [records]);
  const medFooter = meals.length
    ? meals.map((record) => record.medName).filter(Boolean).join("、")
    : "这一天还没有用药记录";
  const growthAsOf = useMemo(() => growth.filter((record) => record.recordedAt.slice(0, 10) <= date), [growth, date]);
  const snapshot = growthDeltas(growthAsOf);
  const latestGrowthDate = growthAsOf.length ? growthAsOf[growthAsOf.length - 1].recordedAt.slice(0, 10) : null;
  const lastFeedingTime = lastFeeding ? Date.parse(lastFeeding.recordedAt) : Number.NaN;
  const lastFeedingElapsed = Number.isFinite(lastFeedingTime) ? formatElapsedLabel(clock - lastFeedingTime) : null;
  const feedingRecords = useMemo(() => records.filter((record) => record.kind === "feeding"), [records]);
  const nursingRecords = useMemo(() => feedingRecords.filter((record) => (record.nurseMin ?? 0) > 0), [feedingRecords]);
  const nursingMinutes = useMemo(() => nursingRecords.reduce((total, record) => total + (record.nurseMin ?? 0), 0), [nursingRecords]);
  const bottleFeedCount = feedingRecords.filter((record) => (record.amountMl ?? 0) > 0).length;
  // Today is not finished yet: average the previous N complete days. When a past
  // date is being viewed, average its N-day window including that date as before.
  const averageSeries = isToday ? series.slice(0, -1) : series.slice(1);
  const seriesMilkTotal = averageSeries.reduce((total, point) => total + point.milkMl, 0);
  const milkAverageDaily = averageSeries.length > 0 ? seriesMilkTotal / averageSeries.length : 0;
  const todayLastFeeding = feedingRecords.reduce<CareRecord | null>((latest, record) => (!latest || record.recordedAt > latest.recordedAt ? record : latest), null);
  const weekdayOfBirthday = age.totalDays + 1;
  const pageHeading = isToday ? "今天也在好好长大" : `翻看${relativeDayLabel(date)}的小日常`;
  const eyebrow = `${isToday ? greeting() : relativeDayLabel(date)} · ${formatDateWithWeekday(date, today)}`;

  const goToPreviousDay = () => setDate((current) => addDaysKey(current, -1));
  const goToNextDay = () => {
    if (date < today) setDate((current) => addDaysKey(current, 1));
  };

  return (
    <div className="page dashboard-page">
      <header className="page-head dashboard-head">
        <div className="page-head-copy">
          <span className="eyebrow">{eyebrow}</span>
          <h1>{pageHeading}<span className="heading-spark" aria-hidden="true">✦</span></h1>
          <p className="page-sub">
            {baby.name} 出生第 {weekdayOfBirthday} 天 · {ageText(baby.birthday, date)}
          </p>
        </div>
        <div className="dashboard-head-right">
          {!isToday && (
            <button type="button" className="today-jump" onClick={() => setDate(today)}>
              回到今天
            </button>
          )}
          <div className="date-switcher" aria-label="切换查看日期">
            <button type="button" className="date-switch-button" onClick={goToPreviousDay} aria-label="前一天">
              <ChevronLeft size={19} />
            </button>
            <div className="date-switcher-label">
              <strong>{isToday ? "今天" : relativeDayLabel(date)}</strong>
              <span>{formatMonthDay(date)}</span>
            </div>
            <button type="button" className="date-switch-button" onClick={goToNextDay} disabled={date >= today} aria-label="后一天">
              <ChevronRight size={19} />
            </button>
          </div>
        </div>
      </header>

      <section className="quick-strip" aria-label="快速记录">
        <div className="quick-intro">
          <span className="quick-plus"><Plus size={19} strokeWidth={2.5} /></span>
          <div>
            <strong>快速记一笔</strong>
            <small>{isToday ? "宝宝的今日小日常" : `补记 ${formatMonthDay(date)} 的记录`}</small>
          </div>
        </div>
        <div className="quick-actions">
          {QUICK_ACTIONS.map((action) => (
            <button
              key={action.label}
              type="button"
              className={cx("quick-action", `tone-${action.tone}`)}
              onClick={() => openEditor({ mode: "create", kind: action.kind, focus: action.focus, date })}
            >
              <span className="quick-action-icon"><KindGlyph kind={action.glyph} size={18} /></span>
              {action.label}
            </button>
          ))}
        </div>
      </section>

      {error && (
        <div className="inline-error" role="alert">
          <span>数据暂时没有加载出来：{error}</span>
          <button type="button" className="btn btn-small btn-ghost" onClick={() => setReloadTick((tick) => tick + 1)}>
            <RefreshCw size={14} />
            重试
          </button>
        </div>
      )}

      {showInitialLoading ? (
        <LoadingBlock label="正在翻开这一天的小手账…" />
      ) : (
        <>
          {isToday && (
            <section className="last-feed-card" aria-label="距离上次喝奶多久">
              <span className="last-feed-icon"><KindGlyph kind="feeding" size={24} /></span>
              <div className="last-feed-copy">
                <span className="card-kicker">FEEDING INTERVAL</span>
                {lastFeeding && lastFeedingElapsed ? (
                  <>
                    <div className="last-feed-line">
                      <span>距离上次喝奶 / 吃饭</span>
                      <strong>{lastFeedingElapsed}</strong>
                    </div>
                    <p>上次喂养：{formatShortDateTime(lastFeeding.recordedAt)} · {lastFeedingDetail(lastFeeding)}</p>
                  </>
                ) : (
                  <>
                    <div className="last-feed-line"><span>距离上次喝奶 / 吃饭</span><strong>还没有喂养记录</strong></div>
                    <p>在 QQ 里说「距离上次喝奶多久了」，或先记一顿奶。</p>
                  </>
                )}
              </div>
              <button type="button" className="btn btn-soft btn-small last-feed-action" onClick={() => openEditor({ mode: "create", kind: "feeding", date })}>
                <Plus size={15} />
                记一顿奶
              </button>
            </section>
          )}

          <section className="summary-grid" aria-label="当日数据概览">
            <SummaryCard
              tone="sun"
              kicker="MILK INTAKE"
              label={isToday ? "今日奶量" : "当日奶量"}
              value={summary?.milkMl ?? 0}
              unit="ml"
              footer={`${bottleFeedCount} 次瓶喂${nursingRecords.length > 0 ? ` · 亲喂 ${formatNumber(nursingMinutes, 0)} min` : ""}`}
              delta={previous ? (summary?.milkMl ?? 0) - previous.milkMl : null}
            />
            <SummaryCard
              tone="mint"
              kicker="PEE"
              label="小便"
              value={summary?.peeCount ?? 0}
              unit="次"
              footer="换尿布的小日常"
              delta={previous ? (summary?.peeCount ?? 0) - previous.peeCount : null}
            />
            <SummaryCard
              tone="peach"
              kicker="POOP"
              label="大便"
              value={summary?.poopCount ?? 0}
              unit="次"
              footer="每个小信号都值得记下"
              delta={previous ? (summary?.poopCount ?? 0) - previous.poopCount : null}
            />
            <SummaryCard
              tone="lilac"
              kicker="MEDICINE"
              label="用药"
              value={summary?.medicationCount ?? 0}
              unit="次"
              footer={medFooter}
              delta={previous ? (summary?.medicationCount ?? 0) - previous.medicationCount : null}
            />
          </section>

          <div className="dashboard-columns">
            <section className="card timeline-card">
              <div className="card-head">
                <div>
                  <span className="card-kicker">DAILY MOMENTS</span>
                  <h2>{isToday ? "今天的小日常" : `${formatMonthDay(date)} 的小日常`}</h2>
                </div>
                <span className="count-pill">{records.length} 条记录</span>
              </div>
              {records.length === 0 ? (
                <EmptyState
                  icon={<NotebookText size={32} />}
                  title="这一天还是空白页"
                  description="从第一顿奶、第一片尿布开始，把宝宝的小日常慢慢填满。"
                  action={
                    <button type="button" className="btn btn-soft" onClick={() => openEditor({ mode: "create", kind: "feeding", date })}>
                      <Plus size={16} />
                      添加第一条记录
                    </button>
                  }
                />
              ) : (
                <div className="record-list">
                  {records.map((record) => (
                    <RecordRow key={record.id} record={record} onEdit={onEditRecord} onDelete={onDeleteRecord} />
                  ))}
                </div>
              )}
            </section>

            <div className="dashboard-side">
              <section className="growth-snapshot">
                <div className="snapshot-orb orb-one" />
                <div className="snapshot-orb orb-two" />
                <div className="snapshot-head">
                  <span className="snapshot-kicker">GROWTH SNAPSHOT</span>
                  <button type="button" className="snapshot-link" onClick={() => onNavigate("growth")}>
                    成长趋势
                    <ArrowUpRight size={15} />
                  </button>
                </div>
                <h2>成长快照</h2>

                {!snapshot.latestWeight && !snapshot.latestHeight ? (
                  <div className="snapshot-empty">
                    <span className="snapshot-empty-icon"><Sprout size={25} /></span>
                    <p>还没有生长记录，<br />记下第一笔身高体重吧。</p>
                    <button type="button" className="snapshot-cta" onClick={() => openEditor({ mode: "create", kind: "growth", focus: "weight", date })}>
                      <Plus size={15} />
                      记下第一笔
                    </button>
                  </div>
                ) : (
                  <>
                    <div className="snapshot-measures">
                      <div className="snapshot-measure">
                        <span>最新体重</span>
                        <strong>
                          {snapshot.latestWeight ? formatNumber(snapshot.latestWeight.weightKg ?? 0, 2) : "—"}
                          <small>kg</small>
                        </strong>
                        <em>
                          {snapshot.latestWeight
                            ? snapshot.weightDelta != null
                              ? `${signedNumber(snapshot.weightDelta, 2)} kg · 较上次`
                              : "第一次测量"
                            : "暂无记录"}
                        </em>
                      </div>
                      <div className="snapshot-divider" />
                      <div className="snapshot-measure">
                        <span>最新身高</span>
                        <strong>
                          {snapshot.latestHeight ? formatNumber(snapshot.latestHeight.heightCm ?? 0, 1) : "—"}
                          <small>cm</small>
                        </strong>
                        <em>
                          {snapshot.latestHeight
                            ? snapshot.heightDelta != null
                              ? `${signedNumber(snapshot.heightDelta, 1)} cm · 较上次`
                              : "第一次测量"
                            : "暂无记录"}
                        </em>
                      </div>
                    </div>
                    <WeightSparkline records={growthAsOf} />
                    <div className="snapshot-foot">
                      <span>{latestGrowthDate ? `最近测量 · ${formatMonthDay(latestGrowthDate)}` : "等待第一笔记录"}</span>
                      <span>{growthAsOf.length} 次测量</span>
                    </div>
                  </>
                )}
              </section>

              <section className="card feeding-digest-card" aria-label={isToday ? "今日喂养" : "当日喂养"}>
                <div className="feeding-digest-head">
                  <div>
                    <span className="card-kicker">FEEDING DIGEST</span>
                    <h3>{isToday ? "今日喂养" : "当日喂养"}</h3>
                  </div>
                  <button type="button" className="text-link" onClick={() => onNavigate("records")}>
                    全部记录
                    <ArrowRight size={14} />
                  </button>
                </div>
                {feedingRecords.length > 0 && summary ? (
                  <>
                    <div className="feeding-digest-stats">
                      <div className="feeding-digest-stat">
                        <span className="digest-stat-icon"><KindGlyph kind="feeding" size={19} /></span>
                        <div>
                          <small>瓶喂奶量</small>
                          <strong>{formatNumber(summary.milkMl, 1)}<em>ml</em></strong>
                          <p>{bottleFeedCount} 次瓶喂</p>
                        </div>
                      </div>
                      <div className="feeding-digest-stat nurse">
                        <span className="digest-stat-icon"><KindGlyph kind="feeding" size={19} /></span>
                        <div>
                          <small>亲喂时长</small>
                          <strong>{formatNumber(nursingMinutes, 1)}<em>min</em></strong>
                          <p>{nursingRecords.length} 次亲喂</p>
                        </div>
                      </div>
                    </div>
                    {milkAverageDaily > 0 && (
                      <div className="feeding-average-row" aria-label={`近${milkRangeDays}天${isToday ? "不含今天" : ""}日均奶量`}>
                        <span className="feeding-average-title">近{milkRangeDays}天日均{isToday ? "（不含今天）" : ""}</span>
                        <strong>{formatNumber(milkAverageDaily, 0)}<em>ml/天</em></strong>
                        <span className="feeding-average-note">{isToday ? "不含今天 · " : ""}{averageSeries.length} 天合计 {formatNumber(seriesMilkTotal, 0)} ml</span>
                        <div className="feeding-average-periods" role="group" aria-label="选择日均奶量统计周期">
                          <button type="button" className={milkRangeDays === 7 ? "active" : undefined} aria-pressed={milkRangeDays === 7} onClick={() => setMilkRangeDays(7)}>7天</button>
                          <button type="button" className={milkRangeDays === 30 ? "active" : undefined} aria-pressed={milkRangeDays === 30} onClick={() => setMilkRangeDays(30)}>30天</button>
                        </div>
                      </div>
                    )}
                    {nursingRecords.length === 0 && (
                      <p className="digest-hint">还没有亲喂记录。可以说「亲喂 10min 左侧」，或点「快速记一笔 → 亲喂」。</p>
                    )}
                    {todayLastFeeding && (
                      <div className="digest-last">
                        <span>最近一次 · {formatClock(todayLastFeeding.recordedAt)}</span>
                        <strong>{lastFeedingDetail(todayLastFeeding)}</strong>
                      </div>
                    )}
                  </>
                ) : (
                  <div className="feeding-digest-empty">
                    <p>{isToday ? "今天" : "这一天"}还没有喂养记录。</p>
                    <button type="button" className="text-link" onClick={() => openEditor({ mode: "create", kind: "feeding", date })}>
                      记第一顿奶
                      <ArrowRight size={14} />
                    </button>
                  </div>
                )}
              </section>
            </div>
          </div>
        </>
      )}
    </div>
  );
}
