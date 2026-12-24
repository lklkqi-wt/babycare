import { Bot, ChevronRight, FileText, House, NotebookText, TrendingUp, UserRound } from "lucide-react";
import type { Baby, Page } from "../types";
import { ageText, genderText } from "../lib/date";
import { Avatar, cx } from "./ui";

const NAV: Array<{ page: Page; label: string; caption: string; icon: typeof House }> = [
  { page: "today", label: "今日", caption: "每天的日常", icon: House },
  { page: "growth", label: "成长趋势", caption: "身高与体重", icon: TrendingUp },
  { page: "records", label: "全部记录", caption: "翻阅每一天", icon: NotebookText },
  { page: "checkups", label: "体检档案", caption: "报告与检查单", icon: FileText },
  { page: "bot", label: "QQ 机器人", caption: "聊天里也能记", icon: Bot },
];

export function Sidebar({
  activePage,
  onNavigate,
  baby,
}: {
  activePage: Page;
  onNavigate: (page: Page) => void;
  baby: Baby;
}) {
  return (
    <aside className="sidebar">
      <div className="sidebar-orb sidebar-orb-one" />
      <div className="sidebar-orb sidebar-orb-two" />

      <button className="brand" onClick={() => onNavigate("today")} aria-label="回到今日">
        <img src="/icon.png" alt="" className="brand-mark" />
        <span className="brand-text">
          <strong>宝宝成长记录</strong>
          <small>LITTLE DAYS, BIG GROWTH</small>
        </span>
      </button>

      <nav className="sidebar-nav" aria-label="主导航">
        <span className="nav-section-label">成长手账</span>
        {NAV.map((item) => {
          const Icon = item.icon;
          const active = activePage === item.page;
          return (
            <button
              key={item.page}
              className={cx("nav-item", active && "active")}
              onClick={() => onNavigate(item.page)}
              aria-current={active ? "page" : undefined}
            >
              <span className="nav-icon">
                <Icon size={19} strokeWidth={active ? 2.3 : 1.9} />
              </span>
              <span className="nav-label">
                <strong>{item.label}</strong>
                <small>{item.caption}</small>
              </span>
              {active && <span className="nav-active-dot" />}
            </button>
          );
        })}
      </nav>

      <div className="sidebar-spacer" />

      <div className="sidebar-note">
        <div className="note-sprout">
          <span className="note-leaf left" />
          <span className="note-leaf right" />
          <span className="note-stem" />
        </div>
        <p>成长不是一场比赛，<br />是一天一天的小小发现。</p>
        <small>致每一个认真长大的日子</small>
      </div>

      <button
        className={cx("sidebar-profile", activePage === "profile" && "active")}
        onClick={() => onNavigate("profile")}
        aria-label="打开宝宝档案"
      >
        <Avatar name={baby.name} gender={baby.gender} size={40} />
        <span className="sidebar-profile-text">
          <strong>{baby.name}</strong>
          <small>{ageText(baby.birthday)} · {genderText(baby.gender)}</small>
        </span>
        <ChevronRight size={17} />
      </button>
    </aside>
  );
}
