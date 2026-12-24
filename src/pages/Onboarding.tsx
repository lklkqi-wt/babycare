import { useState, type FormEvent } from "react";
import { ArrowRight, CircleAlert, Database, LoaderCircle, ShieldCheck, Sparkles } from "lucide-react";
import type { Baby, Gender } from "../types";
import { api, errorMessage } from "../lib/api";
import { ageText, parseDateKey, todayKey } from "../lib/date";
import { FormField, cx } from "../components/ui";

const GENDERS: Array<{ value: Gender; label: string; symbol: string }> = [
  { value: "girl", label: "女孩", symbol: "♀" },
  { value: "boy", label: "男孩", symbol: "♂" },
  { value: "unknown", label: "先不设置", symbol: "·" },
];

export function Onboarding({ onReady }: { onReady: (baby: Baby) => void }) {
  const [name, setName] = useState("");
  const [birthday, setBirthday] = useState("");
  const [gender, setGender] = useState<Gender>("unknown");
  const [error, setError] = useState<string | null>(null);
  const [mode, setMode] = useState<"create" | "demo" | null>(null);
  const today = todayKey();
  const age = birthday && birthday <= today ? ageText(birthday) : null;

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (mode) return;
    setError(null);
    if (!name.trim()) {
      setError("先告诉我们宝宝的名字吧。");
      return;
    }
    if (!birthday) {
      setError("请选择宝宝的生日。");
      return;
    }
    if (parseDateKey(birthday).getTime() > parseDateKey(today).getTime()) {
      setError("生日不能晚于今天哦。");
      return;
    }
    setMode("create");
    try {
      const baby = await api.createBaby(name.trim(), birthday, gender);
      onReady(baby);
    } catch (err) {
      setError(errorMessage(err));
      setMode(null);
    }
  };

  const loadDemo = async () => {
    if (mode) return;
    setError(null);
    setMode("demo");
    try {
      const baby = await api.seedDemoData();
      onReady(baby);
    } catch (err) {
      setError(errorMessage(err));
      setMode(null);
    }
  };

  return (
    <div className="onboarding">
      <div className="onboarding-shell">
        <section className="onboarding-hero">
          <div className="hero-glow" />
          <div className="hero-ring one" />
          <div className="hero-ring two" />

          <header className="hero-brand">
            <img src="/icon.png" alt="" className="hero-brand-mark" />
            <div>
              <strong>宝宝成长记录</strong>
              <small>LITTLE DAYS, BIG GROWTH</small>
            </div>
          </header>

          <div className="hero-copy">
            <span className="hero-eyebrow">A LITTLE BOOK OF GROWING UP</span>
            <h1>
              把小小的每一天，
              <br />
              <em>好好记下来。</em>
            </h1>
            <p>身高、体重、每一顿奶、每一次换尿布，还有那些认真吃药的时刻——都是长大的证据。</p>
          </div>

          <div className="hero-art">
            <div className="hero-float float-weight">
              <span className="float-dot peach" />
              <div>
                <small>体重 · 12月19日</small>
                <strong>7.52 <span>kg</span></strong>
              </div>
              <span className="float-trend">+0.14</span>
            </div>
            <div className="hero-float float-milk">
              <span className="float-dot mint" />
              <div>
                <small>今日奶量</small>
                <strong>780 <span>ml</span></strong>
              </div>
            </div>
            <svg viewBox="0 0 560 330" className="hero-svg" aria-hidden="true">
              <defs>
                <linearGradient id="onboardingArea" x1="0" y1="0" x2="0" y2="1">
                  <stop offset="0%" stopColor="#F5C8A4" stopOpacity=".35" />
                  <stop offset="100%" stopColor="#F5C8A4" stopOpacity="0" />
                </linearGradient>
              </defs>
              <line x1="34" y1="72" x2="536" y2="72" stroke="#EAF2EC" strokeOpacity=".12" />
              <line x1="34" y1="136" x2="536" y2="136" stroke="#EAF2EC" strokeOpacity=".12" />
              <line x1="34" y1="200" x2="536" y2="200" stroke="#EAF2EC" strokeOpacity=".12" />
              <line x1="34" y1="264" x2="536" y2="264" stroke="#EAF2EC" strokeOpacity=".12" />
              <path d="M42 268 C110 260 150 244 208 230 C272 214 300 178 358 155 C412 134 454 112 520 82 L520 278 L42 278 Z" fill="url(#onboardingArea)" />
              <path d="M42 268 C110 260 150 244 208 230 C272 214 300 178 358 155 C412 134 454 112 520 82" fill="none" stroke="#F5C8A4" strokeWidth="4.5" strokeLinecap="round" />
              {[{x: 58, y: 263}, {x: 208, y: 230}, {x: 358, y: 155}, {x: 514, y: 86}].map((point, index) => (
                <g key={index}>
                  <circle cx={point.x} cy={point.y} r="14" fill="#F5C8A4" opacity=".18" />
                  <circle cx={point.x} cy={point.y} r="6" fill="#FFF3E0" stroke="#1F5B51" strokeWidth="2.5" />
                </g>
              ))}
              <path d="M84 106 C82 66 112 42 148 38 C150 76 124 100 84 106 Z" fill="#9ADBC3" opacity=".95" />
              <path d="M86 104 C105 83 122 65 144 45" stroke="#E8FAF3" strokeWidth="2" fill="none" opacity=".6" />
              <path d="M438 66 C456 36 491 32 514 44 C500 72 470 83 438 66 Z" fill="#F3B193" opacity=".92" />
              <path d="M444 64 C465 56 486 49 505 46" stroke="#FFF2E8" strokeWidth="2" fill="none" opacity=".56" />
              <circle cx="480" cy="28" r="13" fill="#F4D48A" opacity=".9" />
              <circle cx="310" cy="92" r="4" fill="#F5C8A4" opacity=".75" />
              <circle cx="386" cy="50" r="3" fill="#9ADBC3" opacity=".7" />
            </svg>
            <div className="hero-art-caption">
              <span>12月20日 · 周日</span>
              <strong>今天也在好好长大</strong>
            </div>
          </div>

          <footer className="hero-footer">
            <div className="hero-footer-line" />
            <p>“长大”这件小事，<br />值得被认真记住。</p>
            <div className="hero-dots" aria-hidden="true"><span /><span /><span /></div>
          </footer>
        </section>

        <section className="onboarding-panel">
          <div className="onboarding-form-wrap">
            <span className="eyebrow">HELLO, LITTLE ONE</span>
            <h2>从今天开始，<br />把成长好好收藏。</h2>
            <p className="onboarding-lead">先花一分钟，为宝宝建一份小小的成长档案。之后每一笔记录，都会住进属于 TA 的小小数据库里。</p>

            <form onSubmit={submit} className="onboarding-form" noValidate>
              <FormField label="宝宝的名字" htmlFor="onboarding-name">
                <input
                  id="onboarding-name"
                  className="text-input onboarding-input"
                  type="text"
                  placeholder="比如：小满"
                  maxLength={20}
                  value={name}
                  onChange={(event) => {
                    setName(event.target.value);
                    setError(null);
                  }}
                  autoComplete="off"
                  autoFocus
                />
              </FormField>

              <FormField
                label="宝宝的生日"
                htmlFor="onboarding-birthday"
                hint={age ? `已经来到这个世界 ${age} 啦` : "我们会用它来计算宝宝的年龄"}
              >
                <input
                  id="onboarding-birthday"
                  className="text-input onboarding-input"
                  type="date"
                  max={today}
                  value={birthday}
                  onChange={(event) => {
                    setBirthday(event.target.value);
                    setError(null);
                  }}
                />
              </FormField>

              <div className="form-field">
                <span className="field-label">TA 是个…</span>
                <div className="gender-options" role="radiogroup" aria-label="宝宝性别">
                  {GENDERS.map((item) => (
                    <button
                      key={item.value}
                      type="button"
                      role="radio"
                      aria-checked={gender === item.value}
                      className={cx("gender-option", `gender-${item.value}`, gender === item.value && "selected")}
                      onClick={() => setGender(item.value)}
                    >
                      <span className="gender-symbol">{item.symbol}</span>
                      <span>{item.label}</span>
                    </button>
                  ))}
                </div>
              </div>

              {error && (
                <div className="onboarding-error" role="alert">
                  <CircleAlert size={17} />
                  <span>{error}</span>
                </div>
              )}

              <button type="submit" className="btn btn-primary onboarding-submit" disabled={mode !== null}>
                {mode === "create" ? <LoaderCircle size={18} className="spin" /> : <Sparkles size={18} />}
                {mode === "create" ? "正在搭建小档案…" : "创建宝宝档案"}
                {mode !== "create" && <ArrowRight size={18} />}
              </button>

              <div className="onboarding-or">
                <span />
                <small>或者</small>
                <span />
              </div>

              <button type="button" className="btn onboarding-demo" onClick={loadDemo} disabled={mode !== null}>
                {mode === "demo" ? <LoaderCircle size={17} className="spin" /> : <Database size={17} />}
                {mode === "demo" ? "正在准备示例…" : "先用示例数据看看"}
              </button>
              <p className="demo-caption">会载入一位 4 个多月大的「小满」和近两周的记录，之后可在「宝宝档案」中清空。</p>
            </form>

            <div className="onboarding-privacy">
              <ShieldCheck size={18} />
              <p><strong>只属于你的本地手账</strong><span>所有数据都保存在这台电脑的 SQLite 数据库里，不会上传到任何服务器。</span></p>
            </div>
          </div>
        </section>
      </div>
    </div>
  );
}
