import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import {
  Bot as BotIcon,
  CircleAlert,
  Eye,
  EyeOff,
  Info,
  KeyRound,
  Link2,
  LoaderCircle,
  MessageCircle,
  RefreshCw,
  Send,
  ShieldCheck,
  Smartphone,
  Terminal,
  Unplug,
  Wifi,
  WifiOff,
} from "lucide-react";
import type { Baby, BotBinding, BotConfig, BotMode, BotOverview } from "../types";
import { api, errorMessage, makeAccessToken } from "../lib/api";
import { formatShortDateTime } from "../lib/date";
import { ConfirmDialog, CopyButton, FormField, LoadingBlock, Toggle, cx, useToast } from "../components/ui";

function statusMeta(status: BotOverview["status"] | undefined, mode: BotMode) {
  if (mode === "official") {
    if (status?.running) {
      if (status.connectedClients > 0) return { key: "online", label: "官方 QQ 机器人已连接" };
      if (status.lastError) return { key: "error", label: "官方机器人连接失败 · 自动重试中" };
      return { key: "waiting", label: "正在连接 QQ 官方网关…" };
    }
    if (status?.lastError) return { key: "error", label: "官方机器人启动失败" };
    return { key: "off", label: "服务未启用" };
  }
  if (status?.running) {
    if (status.connectedClients > 0) {
      return { key: "online", label: `已连接 · ${status.connectedClients} 个客户端` };
    }
    return { key: "waiting", label: "等待 OneBot 客户端连接" };
  }
  if (status?.lastError) return { key: "error", label: "服务启动失败" };
  return { key: "off", label: "服务未启用" };
}

function maskCode(code: string): string {
  return code.length === 6 ? `${code.slice(0, 3)} ${code.slice(3)}` : code;
}

function secondsToClock(total: number): string {
  const minutes = Math.floor(total / 60);
  const seconds = total % 60;
  return `${String(minutes).padStart(2, "0")}:${String(seconds).padStart(2, "0")}`;
}

function bindingLabel(binding: BotBinding | null | undefined): string {
  if (!binding) return "这个 QQ";
  return binding.displayName || (binding.provider === "official" ? "QQ 官方用户" : `QQ ${binding.userId}`);
}

export function BotPage({ baby }: { baby: Baby }) {
  const { notify } = useToast();
  const [overview, setOverview] = useState<BotOverview | null>(null);
  const [form, setForm] = useState<BotConfig | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [showToken, setShowToken] = useState(false);
  const [showSecret, setShowSecret] = useState(false);
  const [saving, setSaving] = useState(false);
  const [generating, setGenerating] = useState(false);
  const [unbindTarget, setUnbindTarget] = useState<BotBinding | null>(null);
  const [unbinding, setUnbinding] = useState(false);
  const [now, setNow] = useState(Date.now());

  const dirtyRef = useRef(false);
  const hasLoadedRef = useRef(false);
  const seenBindingsRef = useRef<Set<string> | null>(null);
  const logsRef = useRef<HTMLDivElement | null>(null);

  const refresh = useCallback(
    async (syncForm = false) => {
      try {
        const data = await api.getBotOverview();
        setOverview(data);
        setLoadError(null);
        if (!dirtyRef.current || syncForm) {
          setForm(data.config);
          dirtyRef.current = false;
        }
        const seen = seenBindingsRef.current;
        const currentKeys = new Set(data.bindings.map((binding) => `${binding.provider}:${binding.id}`));
        if (seen && hasLoadedRef.current) {
          const added = data.bindings.filter((binding) => !seen.has(`${binding.provider}:${binding.id}`));
          if (added.length > 0) {
            notify(`QQ 绑定成功：${bindingLabel(added[0])}`);
          }
        }
        seenBindingsRef.current = currentKeys;
        hasLoadedRef.current = true;
      } catch (err) {
        if (!hasLoadedRef.current) setLoadError(errorMessage(err));
      }
    },
    [notify],
  );

  useEffect(() => {
    void refresh(true);
    const poll = window.setInterval(() => void refresh(false), 1800);
    const tick = window.setInterval(() => setNow(Date.now()), 500);
    return () => {
      window.clearInterval(poll);
      window.clearInterval(tick);
    };
  }, [refresh]);

  const logCount = overview?.logs.length ?? 0;
  useEffect(() => {
    if (logsRef.current) logsRef.current.scrollTop = logsRef.current.scrollHeight;
  }, [logCount]);

  if (!overview || !form) {
    return (
      <div className="page bot-page">
        <BotHeader meta={statusMeta(undefined, "onebot")} />
        {loadError ? (
          <div className="inline-error" role="alert">
            <span>QQ 机器人状态读取失败：{loadError}</span>
            <button type="button" className="btn btn-small btn-ghost" onClick={() => void refresh(true)}>
              <RefreshCw size={14} />重试
            </button>
          </div>
        ) : (
          <LoadingBlock label="正在读取 QQ 机器人的状态…" />
        )}
      </div>
    );
  }

  const { config, status, bindings, logs, pendingCode } = overview;
  const dirty = JSON.stringify(form) !== JSON.stringify(config);
  const savedMode = config.mode;
  const officialActive = savedMode === "official";
  const meta = statusMeta(status, savedMode);
  const online = Boolean(status.running && status.connectedClients > 0);
  const expectedPath = "onebot/v11/ws";
  const endpoint = status.listening ?? `ws://${form.host || "127.0.0.1"}:${form.port || 17300}/${expectedPath}`;
  const secondsLeft = pendingCode ? Math.max(0, Math.ceil((new Date(pendingCode.expiresAt).getTime() - now) / 1000)) : 0;
  const codeActive = Boolean(pendingCode && secondsLeft > 0 && status.running);
  const progress = pendingCode ? Math.min(100, Math.max(0, (secondsLeft / 300) * 100)) : 0;
  const runtimeLabel = online ? (officialActive ? "已连接" : "在线") : status.running ? (officialActive && status.lastError ? "重连中" : officialActive ? "连接中" : "监听中") : "未运行";

  const patchForm = (patch: Partial<BotConfig>) => {
    dirtyRef.current = true;
    setForm((current) => (current ? { ...current, ...patch } : current));
  };

  const saveConfig = async (event?: FormEvent) => {
    event?.preventDefault();
    if (saving) return;
    setSaving(true);
    try {
      const payload: BotConfig = {
        ...form,
        mode: form.mode,
        host: form.host.trim(),
        accessToken: form.accessToken.trim(),
        port: Number(form.port) || 0,
        officialAppId: form.officialAppId.trim(),
        officialAppSecret: form.officialAppSecret.trim(),
      };
      const savedStatus = await api.saveBotConfig(payload);
      dirtyRef.current = false;
      setForm(payload);
      await refresh(true);
      if (savedStatus.lastError) {
        notify("配置已保存，但服务没有成功启动，请查看错误提示", "error");
      } else if (payload.enabled) {
        notify(status.running ? "QQ 机器人服务已重启" : "QQ 机器人服务已启动");
      } else {
        notify("QQ 机器人服务已停止");
      }
    } catch (err) {
      notify(errorMessage(err), "error");
    } finally {
      setSaving(false);
    }
  };

  const resetForm = () => {
    dirtyRef.current = false;
    setForm(config);
  };

  const generateCode = async () => {
    if (generating) return;
    setGenerating(true);
    try {
      await api.generateBindCode();
      await refresh(false);
      setNow(Date.now());
      notify("绑定码已生成，5 分钟内有效且仅可使用一次");
    } catch (err) {
      notify(errorMessage(err), "error");
    } finally {
      setGenerating(false);
    }
  };

  const confirmUnbind = async () => {
    if (!unbindTarget || unbinding) return;
    setUnbinding(true);
    try {
      await api.removeBotBinding(unbindTarget.id);
      setUnbindTarget(null);
      await refresh(false);
      notify("已解除这个 QQ 的绑定");
    } catch (err) {
      notify(errorMessage(err), "error");
    } finally {
      setUnbinding(false);
    }
  };

  return (
    <div className="page bot-page">
      <BotHeader meta={meta} />

      <div className="bot-grid">
        <section className="card bot-config-card">
          <div className="card-head bot-config-head">
            <div>
              <span className="card-kicker">{form.mode === "official" ? "QQ OPEN PLATFORM" : "ONEBOT v11 GATEWAY"}</span>
              <h2>连接设置</h2>
            </div>
            <div className="bot-enable">
              <div>
                <strong>启用 QQ 机器人服务</strong>
                <small>
                  {form.mode === "official"
                    ? form.enabled ? "保存后连接 QQ 官方机器人网关" : "关闭后不会连接 QQ 官方网关"
                    : form.enabled ? "保存后开始监听，客户端即可连接" : "关闭时不会监听任何端口"}
                </small>
              </div>
              <Toggle checked={form.enabled} onChange={(checked) => patchForm({ enabled: checked })} label="启用 QQ 机器人服务" />
            </div>
          </div>

          <div className="bot-mode-tabs" role="tablist" aria-label="QQ 机器人接入方式">
            <button
              type="button"
              role="tab"
              aria-selected={form.mode === "official"}
              className={cx("bot-mode-tab", form.mode === "official" && "active")}
              onClick={() => patchForm({ mode: "official" })}
            >
              <span className="bot-mode-icon"><BotIcon size={20} /></span>
              <span><strong>官方 QQ 机器人</strong><small>QQ 开放平台 · AppID / AppSecret</small></span>
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={form.mode === "onebot"}
              className={cx("bot-mode-tab", form.mode === "onebot" && "active")}
              onClick={() => patchForm({ mode: "onebot" })}
            >
              <span className="bot-mode-icon"><Link2 size={20} /></span>
              <span><strong>OneBot 网关</strong><small>NapCat / LLOneBot · 反向 WebSocket</small></span>
            </button>
          </div>

          <form onSubmit={saveConfig} className="bot-config-form">
            {form.mode === "official" ? (
              <>
                <div className="bot-host-grid official-credentials-grid">
                  <FormField label="机器人 AppID" htmlFor="bot-app-id" hint="QQ 开放平台 → 机器人 → 开发设置里的 AppID（不是 QQ 号）。">
                    <input
                      id="bot-app-id"
                      className="text-input"
                      type="text"
                      inputMode="numeric"
                      value={form.officialAppId}
                      placeholder="例如 102345678"
                      spellCheck={false}
                      autoComplete="off"
                      onChange={(event) => patchForm({ officialAppId: event.target.value })}
                    />
                  </FormField>
                  <FormField label="机器人 AppSecret" htmlFor="bot-app-secret" hint="只保存在本机 SQLite，不会写入消息日志。">
                    <div className="token-input-wrap official-secret-wrap">
                      <KeyRound size={16} className="token-prefix" />
                      <input
                        id="bot-app-secret"
                        className="text-input token-input"
                        type={showSecret ? "text" : "password"}
                        value={form.officialAppSecret}
                        placeholder="粘贴开放平台的 AppSecret"
                        spellCheck={false}
                        autoComplete="off"
                        onChange={(event) => patchForm({ officialAppSecret: event.target.value })}
                      />
                      <button
                        type="button"
                        className="token-icon-button"
                        onClick={() => setShowSecret((value) => !value)}
                        aria-label={showSecret ? "隐藏 AppSecret" : "显示 AppSecret"}
                        title={showSecret ? "隐藏" : "显示"}
                      >
                        {showSecret ? <EyeOff size={17} /> : <Eye size={17} />}
                      </button>
                    </div>
                  </FormField>
                </div>
                <div className="official-info-strip">
                  <ShieldCheck size={18} />
                  <div>
                    <strong>不需要公网回调地址</strong>
                    <small>应用会直接连接 QQ 官方 WebSocket 网关，不开放本机端口。请先在 QQ 开放平台完成机器人能力配置、沙箱测试成员/群设置，并确保已启用单聊或群聊能力。</small>
                  </div>
                </div>
              </>
            ) : (
              <>
                <div className="bot-host-grid">
                  <FormField label="监听地址" htmlFor="bot-host" hint="本机使用保持 127.0.0.1；如需局域网连接可改为 0.0.0.0。">
                    <input
                      id="bot-host"
                      className="text-input"
                      type="text"
                      value={form.host}
                      placeholder="127.0.0.1"
                      spellCheck={false}
                      autoComplete="off"
                      onChange={(event) => patchForm({ host: event.target.value })}
                    />
                  </FormField>
                  <FormField label="端口" htmlFor="bot-port" hint="1024–65535，选择一个未被占用的端口。">
                    <input
                      id="bot-port"
                      className="text-input"
                      type="number"
                      min={1024}
                      max={65535}
                      value={form.port || ""}
                      placeholder="17300"
                      onChange={(event) => patchForm({ port: event.target.value === "" ? 0 : Number(event.target.value) })}
                    />
                  </FormField>
                </div>

                <FormField label="访问令牌 Access Token" htmlFor="bot-token" hint="OneBot 客户端连接时必须携带它。请只分享给你信任的机器人框架。">
                  <div className="token-input-wrap">
                    <KeyRound size={16} className="token-prefix" />
                    <input
                      id="bot-token"
                      className="text-input token-input"
                      type={showToken ? "text" : "password"}
                      value={form.accessToken}
                      spellCheck={false}
                      autoComplete="off"
                      onChange={(event) => patchForm({ accessToken: event.target.value })}
                    />
                    <button type="button" className="token-icon-button" onClick={() => setShowToken((value) => !value)} aria-label={showToken ? "隐藏访问令牌" : "显示访问令牌"} title={showToken ? "隐藏" : "显示"}>
                      {showToken ? <EyeOff size={17} /> : <Eye size={17} />}
                    </button>
                    <button type="button" className="token-icon-button" onClick={() => patchForm({ accessToken: makeAccessToken(32) })} aria-label="随机生成访问令牌" title="随机生成一个新令牌">
                      <RefreshCw size={16} />
                    </button>
                  </div>
                </FormField>
              </>
            )}

            <div className="bot-group-option">
              <div>
                <strong>允许在群聊中使用</strong>
                <small>
                  {form.mode === "official"
                    ? "开启后，群里 @机器人 的消息才会处理；数据仍只对完成绑定的 QQ 开放。"
                    : "开启后，群里需要 @机器人 才会响应；数据仍只对完成绑定的 QQ 开放。"}
                </small>
              </div>
              <Toggle checked={form.allowGroup} onChange={(checked) => patchForm({ allowGroup: checked })} label="允许在群聊中使用" />
            </div>

            {form.mode === "onebot" && (
              <div className="bot-endpoint-preview">
                <div className="endpoint-icon"><Link2 size={18} /></div>
                <div className="endpoint-text">
                  <small>OneBot v11 反向 WebSocket 地址</small>
                  <code>{endpoint}</code>
                </div>
                <CopyButton text={endpoint} label="复制地址" />
              </div>
            )}

            {status.lastError && (
              <div className="bot-start-error" role="alert">
                <CircleAlert size={19} />
                <div>
                  <strong>{status.running ? "连接异常，正在自动重试" : "服务没有成功启动"}</strong>
                  <p>{status.lastError}</p>
                </div>
              </div>
            )}

            {dirty && (
              <div className="unsaved-hint">
                <Info size={15} />
                有尚未保存的更改，保存后才会生效。
              </div>
            )}

            <div className="bot-config-actions">
              <button type="button" className="btn btn-ghost" onClick={resetForm} disabled={!dirty || saving}>
                还原
              </button>
              <button type="submit" className="btn btn-primary" disabled={saving}>
                {saving && <LoaderCircle size={17} className="spin" />}
                {saving ? "正在应用…" : form.enabled ? (status.running ? "保存并重启服务" : "保存并启动服务") : "保存并停止服务"}
              </button>
            </div>
          </form>
        </section>

        <section className="card bot-pair-card">
          <div className="card-head bot-pair-head">
            <div>
              <span className="card-kicker">PAIR YOUR QQ</span>
              <h2>绑定 QQ</h2>
            </div>
            <span className={cx("bot-runtime-dot", meta.key)} title={meta.label}>
              <span className="dot" />
              {runtimeLabel}
            </span>
          </div>
          <p className="bot-pair-lead">
            {officialActive
              ? `服务连上 QQ 官方网关后，用你的 QQ 给机器人发消息完成绑定，才能为${baby.name}记录和查看数据。绑定码 5 分钟内有效，且只能使用一次。`
              : `只有绑定了的 QQ 会话才能为${baby.name}记录和查看数据。绑定码 5 分钟内有效，且只能使用一次。`}
          </p>

          {!status.running ? (
            <div className="pair-offline">
              <div className="pair-offline-icon">
                <WifiOff size={27} />
              </div>
              <strong>服务还没有启动</strong>
              <p>{form.enabled ? "保存左侧的连接设置后，这里就可以生成绑定码。" : "先在左侧启用 QQ 机器人服务并保存，再来生成绑定码。"}</p>
            </div>
          ) : codeActive && pendingCode ? (
            <div className="bind-code-box">
              <span className="bind-code-eyebrow">在 QQ 中向机器人发送这条指令</span>
              <div className="bind-code-display" aria-live="polite">{maskCode(pendingCode.code)}</div>
              <div className="bind-code-progress" aria-hidden="true">
                <span style={{ width: `${progress}%` }} />
              </div>
              <div className="bind-code-meta">
                <span>剩余 {secondsToClock(secondsLeft)}</span>
                <span>仅可使用一次</span>
              </div>
              <div className="bind-code-actions">
                <CopyButton text={`绑定 ${pendingCode.code}`} label="复制绑定指令" copiedLabel="已复制指令" className="btn btn-primary btn-small" />
                <button type="button" className="btn btn-ghost btn-small" onClick={() => void generateCode()} disabled={generating}>
                  {generating ? <LoaderCircle size={15} className="spin" /> : <RefreshCw size={14} />}
                  换一个
                </button>
              </div>
              {status.connectedClients === 0 && (
                <p className="bind-code-note">
                  <Info size={14} />
                  {officialActive ? "正在连接 QQ 官方网关；状态变为「官方 QQ 机器人已连接」后再发送指令。" : "正在等待 OneBot 客户端连接，连接后发送指令才会生效。"}
                </p>
              )}
            </div>
          ) : (
            <div className="pair-generate">
              <div className="pair-code-placeholder" aria-hidden="true">•••&nbsp;&nbsp;•••</div>
              <p>
                {officialActive ? "点击生成 6 位绑定码，然后用你的 QQ 私聊机器人发送：" : "点击生成 6 位绑定码，然后在 QQ 里发送："}
                <code>绑定 123456</code>
              </p>
              <button type="button" className="btn btn-primary" onClick={() => void generateCode()} disabled={generating}>
                {generating ? <LoaderCircle size={17} className="spin" /> : <KeyRound size={17} />}
                {generating ? "正在生成…" : "生成绑定码"}
              </button>
            </div>
          )}

          <div className="bindings-head">
            <h3>已绑定的 QQ</h3>
            <span className="bindings-count">{bindings.length}</span>
          </div>
          {bindings.length === 0 ? (
            <div className="bindings-empty">
              <span className="bindings-empty-icon"><MessageCircle size={22} /></span>
              <p>
                还没有绑定的 QQ。<br />
                {officialActive
                  ? "服务连上官方网关后，生成绑定码并在 QQ 里发给机器人即可。"
                  : "生成绑定码后，在 QQ 里发给机器人即可。"}
              </p>
            </div>
          ) : (
            <div className="bindings-list">
              {bindings.map((binding) => {
                const initial = bindingLabel(binding).slice(0, 1);
                return (
                  <div className="binding-row" key={binding.id}>
                    <span className={cx("binding-avatar", binding.chatType === "group" && "group")}>{initial}</span>
                    <div className="binding-body">
                      <strong>{bindingLabel(binding)}</strong>
                      <span>
                        {binding.provider === "official"
                          ? binding.chatType === "group" ? "QQ 官方 · 群聊" : "QQ 官方 · 私聊"
                          : `${binding.chatType === "group" ? `群聊 ${binding.groupId}` : "私聊"} · QQ ${binding.userId}`}
                      </span>
                      <small>最近活跃 {formatShortDateTime(binding.lastActiveAt)}</small>
                    </div>
                    <button type="button" className="icon-button danger" onClick={() => setUnbindTarget(binding)} title="解除绑定" aria-label="解除这个 QQ 的绑定">
                      <Unplug size={16} />
                    </button>
                  </div>
                );
              })}
            </div>
          )}
        </section>
      </div>

      <div className="bot-lower-grid">
        <section className="card bot-guide-card">
          <div className="card-head">
            <div>
              <span className="card-kicker">HOW TO CONNECT</span>
              <h2>{form.mode === "official" ? "三步接入官方 QQ 机器人" : "三步接入 QQ"}</h2>
            </div>
            <span className="guide-badge">{form.mode === "official" ? "QQ 开放平台 · AppID / AppSecret" : "OneBot v11 · 反向 WebSocket"}</span>
          </div>
          {form.mode === "official" ? (
            <>
              <ol className="guide-steps">
                <li>
                  <span className="guide-number">1</span>
                  <div>
                    <strong>在 QQ 开放平台准备机器人凭证</strong>
                    <p>打开 <code>q.qq.com</code> 的机器人页面，在「开发设置」中复制 <b>AppID</b> 与 <b>AppSecret</b>。在沙箱配置/测试范围内加入你的 QQ 或测试群，并确认机器人已获得单聊、群聊能力（以平台当前要求为准）。</p>
                  </div>
                </li>
                <li>
                  <span className="guide-number">2</span>
                  <div>
                    <strong>回到这里填写并启用</strong>
                    <p>选择「官方 QQ 机器人」，填入 AppID 与 AppSecret → 打开「启用」→ 保存并启动。应用会直接连接 QQ 官方网关；状态变成「官方 QQ 机器人已连接」就说明凭证与网络正常。</p>
                  </div>
                </li>
                <li>
                  <span className="guide-number">3</span>
                  <div>
                    <strong>生成绑定码，在 QQ 里发给机器人</strong>
                    <p>用你的 QQ 私聊机器人发送 <code>绑定 123456</code>。私聊和每个群要分别绑定：在测试群里也要先 @机器人 再发送一次绑定码（私聊绑过不会自动带到群里）。绑定成功后，发送「今天奶量480ml 大便2次」这类句子即可记录和查看。</p>
                  </div>
                </li>
              </ol>
              <div className="guide-caution">
                <ShieldCheck size={16} />
                <span>AppSecret 只保存在本机 SQLite，除了向腾讯官方 <code>api.bot.qq.com</code> 换取 access_token 外不会发往其他地址；请不要截图分享。若平台仅把机器人放在沙箱，只有沙箱测试成员/群能和它对话。</span>
              </div>
            </>
          ) : (
            <>
              <ol className="guide-steps">
                <li>
                  <span className="guide-number">1</span>
                  <div>
                    <strong>准备一个 OneBot v11 客户端</strong>
                    <p>在运行 QQ 的电脑上安装并登录 <b>NapCatQQ</b>、<b>LLOneBot</b> 等支持 OneBot v11 的机器人框架。本应用不内置 QQ 客户端。</p>
                  </div>
                </li>
                <li>
                  <span className="guide-number">2</span>
                  <div>
                    <strong>添加「反向 WebSocket」连接</strong>
                    <p>URL 填写 <code>ws://{form.host === "0.0.0.0" ? "127.0.0.1" : form.host || "127.0.0.1"}:{form.port || 17300}/{expectedPath}</code>，Access Token 填写上方访问令牌，然后启用客户端。</p>
                  </div>
                </li>
                <li>
                  <span className="guide-number">3</span>
                  <div>
                    <strong>生成绑定码，在 QQ 里发送给机器人</strong>
                    <p>私聊机器人发送 <code>绑定 123456</code>；私聊和每个群要分别绑定，在群里也要先 @机器人 再发送一次绑定码。绑定成功后，就能直接对话记录和查看数据了。</p>
                  </div>
                </li>
              </ol>
              <div className="guide-caution">
                <ShieldCheck size={16} />
                <span>绑定码一次有效，过期请重新生成。请保管好访问令牌，不要把绑定了的 QQ 借给陌生人使用。</span>
              </div>
            </>
          )}
        </section>

        <section className="card bot-examples-card">
          <div className="card-head">
            <div>
              <span className="card-kicker">SAY IT LIKE THIS</span>
              <h2>在 QQ 里这样说</h2>
            </div>
            <span className="example-bot-icon"><BotIcon size={20} /></span>
          </div>
          <div className="example-group">
            <span className="example-label">记录</span>
            <div className="example-chips">
              <code>记录 体重8.4kg 身高68cm</code>
              <code>今天奶量480ml 大便2次 小便6次</code>
              <code>吃药 维生素D3 1滴</code>
              <code>昨天 8:30 奶量180ml</code>
            </div>
          </div>
          <div className="example-group">
            <span className="example-label">查看</span>
            <div className="example-chips">
              <code>查看今天</code>
              <code>查看昨天</code>
              <code>查看最近7天</code>
              <code>本月汇总</code>
              <code>成长趋势</code>
            </div>
          </div>
          <p className="example-foot"><Terminal size={14} />直接发一句话就好，不需要背固定格式；带「记录」两个字时一定会按记录处理。</p>
        </section>
      </div>

      <section className="card bot-logs-card">
        <div className="card-head">
          <div>
            <span className="card-kicker">LIVE MESSAGE LOG</span>
            <h2>最近消息</h2>
          </div>
          <span className="logs-live"><span className={cx("live-dot", online && "online")} />每 2 秒自动刷新 · 保留最近 250 条</span>
        </div>
        {logs.length === 0 ? (
          <div className="logs-empty">
            <span><MessageCircle size={25} /></span>
            <p>这里会显示机器人收发的 QQ 消息，方便你确认连接和排查问题。<br />去 QQ 里给它发一句「查看今天」试试看吧。</p>
          </div>
        ) : (
          <div className="logs-list" ref={logsRef}>
            {logs.map((log) => (
              <div key={log.id} className={cx("log-row", `log-${log.direction}`)}>
                <span className="log-badge">
                  {log.direction === "system" ? <Info size={14} /> : log.direction === "in" ? <MessageCircle size={14} /> : <Send size={14} />}
                  {log.direction === "system" ? "系统" : log.direction === "in" ? "收到" : "回复"}
                </span>
                <div className="log-main">
                  <div className="log-meta">
                    <strong>{log.peer}</strong>
                    <span>{formatShortDateTime(log.createdAt)}</span>
                  </div>
                  <p>{log.content}</p>
                </div>
              </div>
            ))}
          </div>
        )}
      </section>

      <ConfirmDialog
        open={Boolean(unbindTarget)}
        title="解除这个 QQ 的绑定？"
        description={
          <p>
            解除后，<strong>{bindingLabel(unbindTarget)}</strong> 将无法再记录或查看{baby.name}的数据。已经记下的内容不受影响，之后也可以重新生成绑定码再次绑定。
          </p>
        }
        confirmLabel="解除绑定"
        cancelLabel="保留绑定"
        danger
        busy={unbinding}
        onCancel={() => {
          if (!unbinding) setUnbindTarget(null);
        }}
        onConfirm={() => void confirmUnbind()}
      />
    </div>
  );
}

function BotHeader({ meta }: { meta: { key: string; label: string } }) {
  return (
    <header className="page-head bot-head">
      <div className="page-head-copy">
        <span className="eyebrow">QQ COMPANION</span>
        <h1>QQ 机器人</h1>
        <p className="page-sub">把记录搬进聊天框：在 QQ 里说一句，成长档案就多一笔。</p>
      </div>
      <div className={cx("bot-status-pill", meta.key)}>
        {meta.key === "online" ? <Wifi size={16} /> : meta.key === "waiting" ? <LoaderCircle size={16} className="slow-spin" /> : meta.key === "error" ? <CircleAlert size={16} /> : <Smartphone size={16} />}
        <span className="status-pill-dot" />
        {meta.label}
      </div>
    </header>
  );
}
