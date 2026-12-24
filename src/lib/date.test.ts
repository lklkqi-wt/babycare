import { describe, expect, it } from "vitest";
import {
  addDaysKey,
  addMonthKey,
  ageParts,
  ageText,
  combineLocalDateTime,
  dateKey,
  diffDays,
  formatDateWithWeekday,
  formatMonthDay,
  formatNumber,
  monthRange,
  parseDateKey,
  signedNumber,
  splitLocalDateTime,
  todayKey,
} from "./date";

describe("local date helpers", () => {
  it("uses local calendar dates rather than UTC strings", () => {
    expect(dateKey(new Date(2026, 11, 20, 23, 30))).toBe("2026-12-20");
    expect(parseDateKey("2026-12-20").getDate()).toBe(20);
  });

  it("adds days across month and year boundaries", () => {
    expect(addDaysKey("2026-12-31", 1)).toBe("2027-01-01");
    expect(addDaysKey("2026-03-01", -1)).toBe("2026-02-28");
    expect(diffDays("2026-12-14", "2026-12-20")).toBe(6);
  });

  it("formats Chinese date labels", () => {
    expect(formatMonthDay("2026-12-20")).toBe("12月20日");
    expect(formatDateWithWeekday("2026-12-20", "2026-12-20")).toBe("12月20日 星期日");
    expect(formatDateWithWeekday("2025-12-20", "2026-12-20")).toContain("2025年");
  });

  it("computes age parts and readable age labels", () => {
    expect(ageParts("2026-08-04", "2026-12-20")).toMatchObject({ years: 0, months: 4, days: 16, totalDays: 138 });
    expect(ageText("2026-12-20", "2026-12-20")).toBe("今天出生");
    expect(ageText("2026-11-18", "2026-12-20")).toBe("1 个月 2 天");
    expect(ageText("2024-12-20", "2026-12-20")).toBe("2 岁");
  });

  it("round-trips local ISO timestamps", () => {
    const iso = combineLocalDateTime("2026-12-19", "08:30");
    expect(iso).toBe("2026-12-19T08:30:00");
    expect(splitLocalDateTime(iso)).toEqual({ date: "2026-12-19", time: "08:30" });
  });

  it("moves and measures months", () => {
    expect(addMonthKey("2026-12", 1)).toBe("2027-01");
    expect(addMonthKey("2026-01", -1)).toBe("2025-12");
    expect(monthRange("2026-02")).toEqual({ start: "2026-02-01", end: "2026-02-28" });
  });

  it("formats numbers for milk, growth deltas and today keys", () => {
    expect(formatNumber(519.5, 1)).toBe("519.5");
    expect(formatNumber(1234, 0)).toBe("1,234");
    expect(signedNumber(0.14, 2)).toBe("+0.14");
    expect(signedNumber(-0.5, 1)).toBe("−0.5");
    expect(signedNumber(0.001, 2)).toBe("持平");
    expect(todayKey(new Date(2026, 0, 2, 0, 5))).toBe("2026-01-02");
  });
});
