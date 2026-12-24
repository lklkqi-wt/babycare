import { useId, useMemo, useState } from "react";
import { ChartLine, Plus } from "lucide-react";
import type { CareRecord, DailyPoint } from "../types";
import { addDaysKey, formatNumber, formatMonthDay, parseDateKey, todayKey, WEEKDAYS_SHORT } from "../lib/date";

type Metric = "weight" | "height";

interface PlotPoint {
  record: CareRecord;
  value: number;
  x: number;
  y: number;
  time: number;
}

function smoothPath(points: PlotPoint[]): string {
  if (points.length === 0) return "";
  if (points.length === 1) return `M ${points[0].x} ${points[0].y}`;
  let path = `M ${points[0].x} ${points[0].y}`;
  for (let index = 0; index < points.length - 1; index += 1) {
    const p0 = points[Math.max(0, index - 1)];
    const p1 = points[index];
    const p2 = points[index + 1];
    const p3 = points[Math.min(points.length - 1, index + 2)];
    const c1x = p1.x + (p2.x - p0.x) / 6;
    const c1y = p1.y + (p2.y - p0.y) / 6;
    const c2x = p2.x - (p3.x - p1.x) / 6;
    const c2y = p2.y - (p3.y - p1.y) / 6;
    path += ` C ${c1x.toFixed(2)} ${c1y.toFixed(2)}, ${c2x.toFixed(2)} ${c2y.toFixed(2)}, ${p2.x.toFixed(2)} ${p2.y.toFixed(2)}`;
  }
  return path;
}

function niceDomain(values: number[], metric: Metric) {
  let low = Math.min(...values);
  let high = Math.max(...values);
  if (high - low < 1e-9) {
    const pad = metric === "weight" ? Math.max(0.25, low * 0.035) : Math.max(1.2, low * 0.035);
    low -= pad;
    high += pad;
  } else {
    const pad = (high - low) * 0.2;
    low -= pad;
    high += pad;
  }
  const rough = (high - low) / 4;
  const magnitude = 10 ** Math.floor(Math.log10(rough));
  const normalized = rough / magnitude;
  const step = (normalized <= 1 ? 1 : normalized <= 2 ? 2 : normalized <= 5 ? 5 : 10) * magnitude;
  const min = Math.floor(low / step) * step;
  const max = Math.ceil(high / step) * step;
  const ticks: number[] = [];
  const count = Math.round((max - min) / step);
  for (let index = 0; index <= count; index += 1) ticks.push(Number((min + step * index).toFixed(6)));
  return { min, max, ticks, step };
}

export function GrowthChart({
  records,
  metric,
  rangeDays,
  onAdd,
}: {
  records: CareRecord[];
  metric: Metric;
  /** 7 or 30 for a rolling window ending today; 0 means all records. */
  rangeDays: number;
  onAdd?: () => void;
}) {
  const [hover, setHover] = useState<number | null>(null);
  const gradientId = useId().replace(/:/g, "");
  const today = todayKey();
  const W = 960;
  const H = 280;
  const padding = { top: 26, right: 24, bottom: 38, left: 54 };
  const plotW = W - padding.left - padding.right;
  const plotH = H - padding.top - padding.bottom;

  const { points, domain } = useMemo(() => {
    const valueOf = (record: CareRecord) => (metric === "weight" ? record.weightKg : record.heightCm);
    const windowStart = rangeDays > 0 ? addDaysKey(today, -(rangeDays - 1)) : null;
    const usable = records
      .filter((record) => record.kind === "growth" && valueOf(record) != null)
      .filter((record) => !windowStart || record.recordedAt.slice(0, 10) >= windowStart)
      .map((record) => ({ record, value: valueOf(record) as number, time: parseDateKey(record.recordedAt.slice(0, 10)).getTime() }))
      .sort((a, b) => (a.record.recordedAt < b.record.recordedAt ? -1 : a.record.recordedAt > b.record.recordedAt ? 1 : a.record.id - b.record.id));
    if (!usable.length) return { points: [] as PlotPoint[], domain: null };
    const domain = niceDomain(usable.map((point) => point.value), metric);
    const firstTime = usable[0].time;
    const lastTime = usable[usable.length - 1].time;
    const xFor = (time: number) => {
      if (lastTime === firstTime) return padding.left + plotW / 2;
      return padding.left + ((time - firstTime) / (lastTime - firstTime)) * plotW;
    };
    const yFor = (value: number) => padding.top + ((domain.max - value) / (domain.max - domain.min)) * plotH;
    return {
      points: usable.map((point) => ({ ...point, x: xFor(point.time), y: yFor(point.value) })),
      domain,
    };
  }, [records, metric, rangeDays, today]);

  const metricLabel = metric === "weight" ? "体重" : "身高";
  const unit = metric === "weight" ? "kg" : "cm";
  const accent = metric === "weight" ? "#DD8455" : "#7A6BD1";
  const accentSoft = metric === "weight" ? "#F5D4BF" : "#D9D3FA";

  if (!points.length || !domain) {
    return (
      <div className="chart-empty">
        <div className="chart-empty-icon">
          <ChartLine size={26} />
        </div>
        <h3>这段时间还没有{metricLabel}记录</h3>
        <p>测量一次、记下一笔，{metricLabel}的变化就会变成一条曲线。</p>
        {onAdd && (
          <button type="button" className="btn btn-soft" onClick={onAdd}>
            <Plus size={16} />
            记录{metricLabel}
          </button>
        )}
      </div>
    );
  }

  const linePath = smoothPath(points);
  const bottomY = padding.top + plotH;
  const areaPath = points.length > 1
    ? `${linePath} L ${points[points.length - 1].x.toFixed(2)} ${bottomY} L ${points[0].x.toFixed(2)} ${bottomY} Z`
    : "";
  const width = domain.max - domain.min;
  const formatTick = (value: number) => formatNumber(value, domain.step < 0.1 ? 2 : 1);
  const labelIndexes = Array.from(new Set([
    0,
    Math.round((points.length - 1) / 2),
    points.length - 1,
  ])).filter((index) => index >= 0);
  const hovered = hover != null ? points[hover] : null;

  return (
    <div className="growth-chart">
      <div className="chart-unit">单位：{unit}</div>
      <div className="chart-plot">
        <svg
          viewBox={`0 0 ${W} ${H}`}
          role="img"
          aria-label={`${metricLabel}成长曲线，共 ${points.length} 个数据点`}
          onMouseLeave={() => setHover(null)}
        >
          <defs>
            <linearGradient id={`fill-${gradientId}`} x1="0" y1="0" x2="0" y2="1">
              <stop offset="0%" stopColor={accentSoft} stopOpacity="0.85" />
              <stop offset="100%" stopColor={accentSoft} stopOpacity="0.06" />
            </linearGradient>
          </defs>
          {domain.ticks.map((tick) => {
            const y = padding.top + ((domain.max - tick) / width) * plotH;
            return (
              <g key={tick}>
                <line x1={padding.left} x2={W - padding.right} y1={y} y2={y} stroke="#EAE3D7" strokeWidth="1" strokeDasharray="3 6" />
                <text x={padding.left - 12} y={y + 4} textAnchor="end" className="chart-axis-label">
                  {formatTick(tick)}
                </text>
              </g>
            );
          })}
          {labelIndexes.map((index) => {
            const point = points[index];
            return (
              <text
                key={index}
                x={point.x}
                y={H - 10}
                textAnchor={points.length === 1 ? "middle" : index === 0 ? "start" : index === points.length - 1 ? "end" : "middle"}
                className="chart-axis-label"
              >
                {formatMonthDay(point.record.recordedAt.slice(0, 10))}
              </text>
            );
          })}
          {areaPath && <path d={areaPath} fill={`url(#fill-${gradientId})`} />}
          {points.length > 1 && (
            <path d={linePath} fill="none" stroke={accent} strokeWidth="3.2" strokeLinecap="round" strokeLinejoin="round" />
          )}
          {points.map((point, index) => (
            <g key={point.record.id}>
              {hover === index && <circle cx={point.x} cy={point.y} r="14" fill={accent} opacity="0.14" />}
              <circle cx={point.x} cy={point.y} r={hover === index ? 6 : 4.8} fill="#FFFDF9" stroke={accent} strokeWidth="3" />
              <circle
                cx={point.x}
                cy={point.y}
                r="19"
                fill="transparent"
                tabIndex={0}
                role="button"
                aria-label={`${formatMonthDay(point.record.recordedAt.slice(0, 10))}，${metricLabel} ${formatNumber(point.value, 2)} ${unit}`}
                onMouseEnter={() => setHover(index)}
                onFocus={() => setHover(index)}
                onBlur={() => setHover(null)}
              />
            </g>
          ))}
        </svg>
        {hovered && (
          <div
            className="chart-tooltip"
            style={{ left: `${(hovered.x / W) * 100}%`, top: `${(hovered.y / H) * 100}%` }}
          >
            <span>{formatMonthDay(hovered.record.recordedAt.slice(0, 10))}</span>
            <strong>{formatNumber(hovered.value, 2)} <small>{unit}</small></strong>
            {hovered.record.note && <em>{hovered.record.note}</em>}
          </div>
        )}
      </div>
    </div>
  );
}

export function WeeklyMilkBars({ points }: { points: DailyPoint[] }) {
  const maxValue = Math.max(100, ...points.map((point) => point.milkMl));
  const today = todayKey();
  return (
    <div className="milk-bars" role="img" aria-label="近 7 天奶量柱状图">
      {points.map((point) => {
        const height = point.milkMl > 0 ? Math.max(7, (point.milkMl / maxValue) * 100) : 0;
        const date = parseDateKey(point.date);
        const isToday = point.date === today;
        return (
          <div key={point.date} className="milk-bar-col" title={`${formatMonthDay(point.date)} · ${formatNumber(point.milkMl, 1)} ml`}>
            <span className="milk-bar-value">{point.milkMl > 0 ? formatNumber(point.milkMl, 0) : ""}</span>
            <div className="milk-bar-track">
              <div
                className={`milk-bar-fill${isToday ? " today" : ""}${point.milkMl > 0 ? " has-value" : ""}`}
                style={{ height: `${height}%` }}
              />
            </div>
            <span className={`milk-bar-label${isToday ? " today" : ""}`}>
              {isToday ? "今天" : `周${WEEKDAYS_SHORT[date.getDay()]}`}
            </span>
          </div>
        );
      })}
    </div>
  );
}
