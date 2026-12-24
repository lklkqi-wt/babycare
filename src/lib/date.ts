export const WEEKDAYS = ["星期日", "星期一", "星期二", "星期三", "星期四", "星期五", "星期六"];
export const WEEKDAYS_SHORT = ["日", "一", "二", "三", "四", "五", "六"];

export function pad2(value: number): string {
  return String(value).padStart(2, "0");
}

/** Local calendar date key, never UTC-shifted. */
export function dateKey(date: Date): string {
  return `${date.getFullYear()}-${pad2(date.getMonth() + 1)}-${pad2(date.getDate())}`;
}

export function parseDateKey(key: string): Date {
  const [year, month, day] = key.split("-").map(Number);
  return new Date(year, (month || 1) - 1, day || 1);
}

export function todayKey(now: Date = new Date()): string {
  return dateKey(now);
}

export function addDaysKey(key: string, days: number): string {
  const date = parseDateKey(key);
  date.setDate(date.getDate() + days);
  return dateKey(date);
}

export function diffDays(fromKey: string, toKey: string): number {
  const from = parseDateKey(fromKey);
  const to = parseDateKey(toKey);
  const ms = Date.UTC(to.getFullYear(), to.getMonth(), to.getDate()) - Date.UTC(from.getFullYear(), from.getMonth(), from.getDate());
  return Math.round(ms / 86_400_000);
}

export function formatMonthDay(key: string): string {
  const date = parseDateKey(key);
  return `${date.getMonth() + 1}月${date.getDate()}日`;
}

export function formatDateWithWeekday(key: string, today: string = todayKey()): string {
  const date = parseDateKey(key);
  const base = `${date.getMonth() + 1}月${date.getDate()}日 ${WEEKDAYS[date.getDay()]}`;
  return date.getFullYear() === parseDateKey(today).getFullYear() ? base : `${date.getFullYear()}年${base}`;
}

export function relativeDayLabel(key: string, today: string = todayKey()): string {
  const delta = diffDays(key, today);
  if (delta === 0) return "今天";
  if (delta === 1) return "昨天";
  if (delta === 2) return "前天";
  if (delta === -1) return "明天";
  return formatMonthDay(key);
}

export function timeKey(date: Date): string {
  return `${pad2(date.getHours())}:${pad2(date.getMinutes())}`;
}

export function nowTimeKey(): string {
  return timeKey(new Date());
}

export function splitLocalDateTime(iso: string): { date: string; time: string } {
  return { date: iso.slice(0, 10), time: iso.slice(11, 16) };
}

export function combineLocalDateTime(date: string, time: string): string {
  return `${date}T${time.length === 5 ? `${time}:00` : time}`;
}

export function formatClock(iso: string): string {
  return iso.slice(11, 16);
}

export function formatShortDateTime(iso: string): string {
  const date = parseDateKey(iso.slice(0, 10));
  return `${date.getMonth() + 1}月${date.getDate()}日 ${iso.slice(11, 16)}`;
}

export function ageParts(birthday: string, onKey: string = todayKey()) {
  const totalDays = Math.max(0, diffDays(birthday, onKey));
  const birth = parseDateKey(birthday);
  const on = parseDateKey(onKey);
  let years = on.getFullYear() - birth.getFullYear();
  let months = on.getMonth() - birth.getMonth();
  let days = on.getDate() - birth.getDate();
  if (days < 0) {
    months -= 1;
    const previousMonthDays = new Date(on.getFullYear(), on.getMonth(), 0).getDate();
    days += previousMonthDays;
  }
  if (months < 0) {
    years -= 1;
    months += 12;
  }
  return { years, months, days, totalDays };
}

export function ageText(birthday: string, onKey: string = todayKey()): string {
  const { years, months, days, totalDays } = ageParts(birthday, onKey);
  if (totalDays === 0) return "今天出生";
  if (years > 0) return months > 0 ? `${years} 岁 ${months} 个月` : `${years} 岁`;
  if (months > 0) return days > 0 ? `${months} 个月 ${days} 天` : `${months} 个月`;
  return `${totalDays} 天`;
}

export function greeting(now: Date = new Date()): string {
  const hour = now.getHours();
  if (hour < 5) return "夜深了";
  if (hour < 11) return "早上好";
  if (hour < 13) return "中午好";
  if (hour < 18) return "下午好";
  return "晚上好";
}

export function genderText(gender: string): string {
  if (gender === "girl") return "女孩";
  if (gender === "boy") return "男孩";
  return "小秘密";
}

export function formatNumber(value: number, maxFractionDigits = 1): string {
  if (!Number.isFinite(value)) return "0";
  return new Intl.NumberFormat("zh-CN", { maximumFractionDigits: maxFractionDigits }).format(value);
}

export function signedNumber(value: number, digits = 2): string {
  if (Math.abs(value) < 0.5 * 10 ** -digits) return "持平";
  const text = formatNumber(Math.abs(value), digits);
  return value > 0 ? `+${text}` : `−${text}`;
}

/** Month utilities. `month` is zero-based; keys are "YYYY-MM". */
export function monthKey(year: number, month: number): string {
  return `${year}-${pad2(month + 1)}`;
}

export function currentMonthKey(): string {
  const now = new Date();
  return monthKey(now.getFullYear(), now.getMonth());
}

export function addMonthKey(ym: string, delta: number): string {
  const [year, month] = ym.split("-").map(Number);
  const date = new Date(year, month - 1 + delta, 1);
  return monthKey(date.getFullYear(), date.getMonth());
}

export function monthRange(ym: string): { start: string; end: string } {
  const [year, month] = ym.split("-").map(Number);
  const start = new Date(year, month - 1, 1);
  const end = new Date(year, month, 0);
  return { start: dateKey(start), end: dateKey(end) };
}

export function formatMonthTitle(ym: string): string {
  const [year, month] = ym.split("-").map(Number);
  return `${year}年${month}月`;
}

export function daysAgoKey(days: number, fromKey: string = todayKey()): string {
  return addDaysKey(fromKey, -days);
}
