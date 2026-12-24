import { useEffect, useMemo, useState } from "react";
import { ArrowRight, CalendarDays, Plus, RefreshCw, Sparkles, Sprout, TrendingUp } from "lucide-react";
import type { Baby, CareRecord, DailyPoint, EditorState, Page, RecordKind } from "../types";
import { api, errorMessage } from "../lib/api";
import {
  addDaysKey,
  formatMonthDay,
  formatNumber,
  formatShortDateTime,
  todayKey,
  WEEKDAYS_SHORT,
  parseDateKey,
} from "../lib/date";
import { LoadingBlock, KindGlyph, cx } from "../components/ui";
import { GrowthChart, WeeklyMilkBars } from "../components/Charts";
import { growthDeltas, recordTitle } from "../components/RecordBits";

type Metric = "weight" | "height";

function StatCard({
  metric,
  value,
  delta,
  date,
  onAdd,
}: {
  metric: Metric;
  value: number | null;
  delta: number | null;
  date: string | null;
  onAdd: () => void;
}) {
  const isWeight = metric === "weight";
  const unit = isWeight ? "kg" : "cm";
  const digits = isWeight ? 2 : 1;
  const title = isWeight ? "最新体重" : "最新身高";
  const kicker = isWeight ? "LATEST WEIGHT" : "LATEST HEIGHT";
  return (
    <article className={cx("growth-stat-card", isWeight ? "tone-peach" : "tone-lilac")}>
      <div className="growth-stat-deco" />
      <div className="growth-stat-top">
        <div>
          <span className="card-kicker">{kicker}</span>
          <h3>{title}</h3>
        </div>
        <span className="growth-stat-icon">
          <KindGlyph kind={isWeight ? "weight" : "height"} size={25} />
        </span>
      </div>
      {value == null ? (
        <div className="growth-stat-empty">
          <p>还没有{isWeight ? "体重" : "身高"}记录</p>
          <button type="button" className="text-link" onClick={onAdd}>
            记下第一笔 <ArrowRight size={14} />
          </button>
        </div>
      ) : (
        <>
          <div className="growth-stat-value">
            {formatNumber(value, digits)}
            <span>{unit}</span>
          </div>
          <div className="growth-stat-meta">
            <span className="growth-delta">{delta == null ? "第一次测量" : `较上次 ${delta > 0 ? "+" : "−"}${formatNumber(Math.abs(delta), digits)} ${unit}`}</span>
            {date && (
              <span className="growth-date">
                <CalendarDays size={14} />
                {formatMonthDay(date)} 测量
              </span>
            )}
          </div>
        </>
      )}
    </article>
  );
}

export function GrowthPage({
  baby,
  refreshKey,
  openEditor,
  onNavigate,
}: {
  baby: Baby;
  refreshKey: number;
  openEditor: (state: EditorState) => void;
  onNavigate: (page: Page) => void;
}) {
  const today = todayKey();
  const [growth, setGrowth] = useState<CareRecord[]>([]);
  const [series, setSeries] = useState<DailyPoint[]>([]);
  const [metric, setMetric] = useState<Metric>("weight");
  const [rangeDays, setRangeDays] = useState(7);
  const [loading, setLoading] = useState(true);
  const [loaded, setLoaded] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [reloadTick, setReloadTick] = useState(0);

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setError(null);
    // One extra older day powers the “有记录日均”: it averages the previous 7
    // completed days and excludes today, whose intake is still in progress.
    Promise.all([api.getGrowthRecords(), api.getDailySeries(addDaysKey(today, -7), today)])
      .then(([records, points]) => {
        if (cancelled) return;
        setGrowth(records);
        setSeries(points);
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
  }, [refreshKey, reloadTick, today]);

  const snapshot = growthDeltas(growth);
  const latestWeightDate = snapshot.latestWeight?.recordedAt.slice(0, 10) ?? null;
  const latestHeightDate = snapshot.latestHeight?.recordedAt.slice(0, 10) ?? null;
  const openGrowth = (focus?: "weight" | "height") => openEditor({ mode: "create", kind: "growth", focus, date: today });
  // Chart/total keep the rolling last-7-days window including today. The average
  // intentionally uses the previous 7 complete days instead (no partial today).
  const recentMilkSeries = series.slice(1);
  const completedMilkSeries = series.slice(0, -1);
  const totalMilk = recentMilkSeries.reduce((sum, point) => sum + point.milkMl, 0);
  const milkDays = recentMilkSeries.filter((point) => point.milkMl > 0).length;
  const completedMilkDays = completedMilkSeries.filter((point) => point.milkMl > 0).length;
  const avgMilk = completedMilkDays > 0 ? completedMilkSeries.reduce((sum, point) => sum + point.milkMl, 0) / completedMilkDays : 0;
  const recentGrowth = useMemo(() => [...growth].reverse().slice(0, 5), [growth]);

  if (loading && !loaded) {
    return (
      <div className="page growth-page">
        <GrowthHeader count={0} onAdd={() => openGrowth()} />
        <LoadingBlock label="正在把成长的轨迹连成线…" />
      </div>
    );
  }

  return (
    <div className="page growth-page">
      <GrowthHeader count={growth.length} onAdd={() => openGrowth()} />

      {error && (
        <div className="inline-error" role="alert">
          <span>成长数据暂时没有加载出来：{error}</span>
          <button type="button" className="btn btn-small btn-ghost" onClick={() => setReloadTick((tick) => tick + 1)}>
            <RefreshCw size={14} />重试
          </button>
        </div>
      )}

      <section className="growth-stats" aria-label="最新生长数据">
        <StatCard
          metric="weight"
          value={snapshot.latestWeight?.weightKg ?? null}
          delta={snapshot.weightDelta}
          date={latestWeightDate}
          onAdd={() => openGrowth("weight")}
        />
        <StatCard
          metric="height"
          value={snapshot.latestHeight?.heightCm ?? null}
          delta={snapshot.heightDelta}
          date={latestHeightDate}
          onAdd={() => openGrowth("height")}
        />
      </section>

      <section className="card growth-chart-card">
        <div className="chart-head">
          <div>
            <span className="card-kicker">GROWTH CURVE</span>
            <h2>{metric === "weight" ? "体重" : "身高"}成长曲线</h2>
          </div>
          <div className="chart-controls">
            <div className="segmented" role="group" aria-label="选择生长指标">
              <button type="button" className={cx(metric === "weight" && "active")} onClick={() => setMetric("weight")} aria-pressed={metric === "weight"}>
                体重
              </button>
              <button type="button" className={cx(metric === "height" && "active")} onClick={() => setMetric("height")} aria-pressed={metric === "height"}>
                身高
              </button>
            </div>
            <div className="segmented" role="group" aria-label="选择时间范围">
              {([{ days: 7, label: "7 天" }, { days: 30, label: "30 天" }, { days: 0, label: "全部" }]).map((range) => (
                <button
                  key={range.days}
                  type="button"
                  className={cx(rangeDays === range.days && "active")}
                  onClick={() => setRangeDays(range.days)}
                  aria-pressed={rangeDays === range.days}
                >
                  {range.label}
                </button>
              ))}
            </div>
          </div>
        </div>
        <GrowthChart records={growth} metric={metric} rangeDays={rangeDays} onAdd={() => openGrowth(metric)} />
        <div className="chart-footnote">
          <span className="legend-dot" style={{ background: metric === "weight" ? "#DD8455" : "#7A6BD1" }} />
          每个点都是一次真实测量，共 {growth.filter((record) => (metric === "weight" ? record.weightKg != null : record.heightCm != null)).length} 次{metric === "weight" ? "体重" : "身高"}记录
        </div>
      </section>

      <section className="growth-bottom-grid">
        <article className="card milk-card">
          <div className="card-head">
            <div>
              <span className="card-kicker">LAST 7 DAYS</span>
              <h2>近 7 天的奶量节奏</h2>
            </div>
            <div className="milk-summary">
              <div>
                <strong>{formatNumber(totalMilk, 0)}<small> ml</small></strong>
                <span>7 天合计</span>
              </div>
              <div>
                <strong>{formatNumber(avgMilk, 0)}<small> ml</small></strong>
                <span>有记录日均 · 不含今天</span>
              </div>
            </div>
          </div>
          {recentMilkSeries.length > 0 ? (
            <WeeklyMilkBars points={recentMilkSeries} />
          ) : (
            <p className="muted-note">还没有奶量记录。</p>
          )}
          <div className="milk-card-foot">
            <span>{recentMilkSeries[0] ? formatMonthDay(recentMilkSeries[0].date) : ""} — {recentMilkSeries[recentMilkSeries.length - 1] ? formatMonthDay(recentMilkSeries[recentMilkSeries.length - 1].date) : ""}</span>
            <span>{milkDays > 0 ? `${milkDays} 天有记录` : "从第一顿奶开始记录吧"}</span>
          </div>
        </article>

        <article className="card growth-history-card">
          <div className="card-head">
            <div>
              <span className="card-kicker">MEASUREMENT NOTES</span>
              <h2>最近测量</h2>
            </div>
            <button type="button" className="text-link" onClick={() => onNavigate("records")}>
              全部记录 <ArrowRight size={14} />
            </button>
          </div>
          {recentGrowth.length === 0 ? (
            <div className="history-empty">
              <span className="history-empty-art"><TrendingUp size={25} /></span>
              <p>还没有测量记录，<br />长高一厘米也值得庆祝。</p>
              <button type="button" className="btn btn-soft btn-small" onClick={() => openGrowth("weight")}>
                <Plus size={15} />记录身高体重
              </button>
            </div>
          ) : (
            <div className="history-list">
              {recentGrowth.map((record) => {
                const date = record.recordedAt.slice(0, 10);
                const parsed = parseDateKey(date);
                return (
                  <div className="history-row" key={record.id}>
                    <div className="history-date">
                      <strong>{formatNumber(parsed.getDate(), 0)}</strong>
                      <small>{parsed.getMonth() + 1}月 · 周{WEEKDAYS_SHORT[parsed.getDay()]}</small>
                    </div>
                    <div className="history-dot-wrap">
                      <span className="history-dot" />
                      <span className="history-line" />
                    </div>
                    <div className="history-body">
                      <strong>{recordTitle(record)}</strong>
                      <small>{formatShortDateTime(record.recordedAt)}{record.note ? ` · ${record.note}` : ""}</small>
                    </div>
                    <KindGlyph kind={record.weightKg == null ? "height" : "weight"} size={19} />
                  </div>
                );
              })}
            </div>
          )}
        </article>
      </section>

      <div className="growth-quote">
        <Sprout size={18} />
        <p>生长不是一条笔直的线，偶尔的停顿也是成长的一部分。<span>— 给认真记录的你</span></p>
        <Sparkles size={16} className="quote-sparkle" />
      </div>
    </div>
  );
}

function GrowthHeader({ count, onAdd }: { count: number; onAdd: () => void }) {
  return (
    <header className="page-head growth-head">
      <div className="page-head-copy">
        <span className="eyebrow">GROW WITH TIME</span>
        <h1>成长趋势</h1>
        <p className="page-sub">把每一次长高、长重，连成一条独一无二的曲线。</p>
      </div>
      <div className="head-actions">
        <span className="head-chip">
          <TrendingUp size={15} />
          已记录 {count} 次测量
        </span>
        <button type="button" className="btn btn-primary" onClick={onAdd}>
          <Plus size={17} />
          记录身高体重
        </button>
      </div>
    </header>
  );
}
