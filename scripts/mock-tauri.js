/* Browser-only mock of the Tauri backend, used by visual smoke tests.
   It never ships in the desktop app; the real app talks to Rust/SQLite. */
(function () {
  const pad = (n) => String(n).padStart(2, "0");
  const key = (d) => `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
  const parseKey = (k) => { const [y, m, d] = k.split("-").map(Number); return new Date(y, m - 1, d); };
  const addDays = (k, n) => { const d = parseKey(k); d.setDate(d.getDate() + n); return key(d); };
  const at = (k, h, m) => `${k}T${pad(h)}:${pad(m)}:00`;
  const nowStamp = () => { const d = new Date(); return `${key(d)}T${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`; };
  const clone = (value) => JSON.parse(JSON.stringify(value));

  function createMock(mode = "empty") {
    let baby = null;
    let records = [];
    let nextId = 1;
    let config = { mode: "onebot", enabled: false, host: "127.0.0.1", port: 17300, accessToken: makeToken(), allowGroup: false, officialAppId: "", officialAppSecret: "" };
    let status = { running: false, connectedClients: 0, listening: null, startedAt: null, lastEventAt: null, selfId: null, lastError: null };
    let bindings = [];
    let logs = [];
    let pending = null;
    let logId = 1;
    let cloudConfig = { mode: "local", host: "cloud.example.com", port: 22, user: "root", revision: 1, lastSyncAt: "2026-12-20T14:25:00+08:00", lastSyncSha: "mock-sha", lastError: null, lastMergeAt: null, lastMergeSummary: null };
    const cloudStatus = () => clone({ config: cloudConfig, keyConfigured: true, knownHostsConfigured: true, localRecordCount: records.length, localSize: 286720, localSha256: "mock-sha", dirty: false });

    function makeToken() {
      const alphabet = "ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";
      const arr = new Uint32Array(28);
      crypto.getRandomValues(arr);
      return Array.from(arr, (v) => alphabet[v % alphabet.length]).join("");
    }

    function summaryFor(date, list) {
      const s = { date, milkMl: 0, feedingCount: 0, peeCount: 0, poopCount: 0, medicationCount: 0, recordCount: list.length };
      for (const r of list) {
        if (r.kind === "feeding") { s.feedingCount += 1; s.milkMl += r.amountMl || 0; }
        if (r.kind === "diaper") { s.peeCount += r.peeCount || 0; s.poopCount += r.poopCount || 0; }
        if (r.kind === "medication") s.medicationCount += 1;
      }
      s.milkMl = Math.round(s.milkMl * 100) / 100;
      return s;
    }
    const byBaby = () => records.filter((r) => r.babyId === baby.id);
    const sortDesc = (list) => [...list].sort((a, b) => (a.recordedAt < b.recordedAt ? 1 : a.recordedAt > b.recordedAt ? -1 : b.id - a.id));

    function pushRecord(kind, date, time, fields, source = "manual") {
      const now = nowStamp();
      const record = {
        id: nextId++, babyId: baby.id, kind, recordedAt: `${date}T${time}:00`,
        weightKg: null, heightCm: null, amountMl: null, nurseMin: null, side: null, peeCount: null, poopCount: null,
        medName: null, dose: null, note: "", source, createdAt: now, updatedAt: now, ...fields,
      };
      records.push(record);
      return record;
    }

    function seedDemo() {
      const now = new Date();
      const today = key(now);
      baby = { id: 1, name: "小满", birthday: addDays(today, -138), gender: "girl", createdAt: nowStamp(), updatedAt: nowStamp() };
      records = [];
      const growthPlan = [[13, 7.10, 63.2], [9, 7.24, 64.0], [5, 7.38, 64.6], [1, 7.52, 65.3]];
      for (const [daysAgo, weightKg, heightCm] of growthPlan) {
        pushRecord("growth", addDays(today, -daysAgo), "09:10", { weightKg, heightCm, note: "晨起测量" }, daysAgo <= 1 ? "qq" : "manual");
      }
      const base = [160, 150, 170, 140, 160];
      const times = ["06:40", "10:10", "14:00", "17:30", "21:10"];
      for (let daysAgo = 13; daysAgo >= 1; daysAgo--) {
        const date = addDays(today, -daysAgo);
        const variation = ((daysAgo * 7) % 5) - 2;
        times.forEach((time, index) => {
          pushRecord("feeding", date, time, { amountMl: base[index] + variation * 5, note: index === 4 ? "睡前奶" : "配方奶" }, daysAgo <= 2 && index === 4 ? "qq" : "manual");
        });
        pushRecord("diaper", date, "20:30", { peeCount: 5 + (daysAgo % 3), poopCount: daysAgo % 4 === 0 ? 2 : 1, note: "全天汇总" }, daysAgo <= 2 ? "qq" : "manual");
        pushRecord("medication", date, "08:30", { medName: "维生素D3", dose: "1 滴", note: "奶后服用" }, "manual");
      }
      const nowMinutes = now.getHours() * 60 + now.getMinutes();
      const minsAgo = (value) => Math.max(0, Math.min(value, nowMinutes - 1));
      const todayStamp = (value) => { const t = new Date(now.getTime() - minsAgo(value) * 60000); return { date: key(t), time: `${pad(t.getHours())}:${pad(t.getMinutes())}` }; };
      let stamp = todayStamp(95);
      pushRecord("feeding", stamp.date, stamp.time, { amountMl: 160, note: "配方奶" });
      stamp = todayStamp(20);
      pushRecord("feeding", stamp.date, stamp.time, { amountMl: 150, note: "配方奶" });
      stamp = todayStamp(42);
      pushRecord("feeding", stamp.date, stamp.time, { amountMl: null, nurseMin: 12, side: "left", note: "午后亲喂" });
      stamp = todayStamp(55);
      pushRecord("diaper", stamp.date, stamp.time, { peeCount: 2, poopCount: 1, note: "黄色软便" }, "qq");
      stamp = todayStamp(35);
      pushRecord("medication", stamp.date, stamp.time, { medName: "维生素D3", dose: "1 滴", note: "" });

      const nowIso = new Date(now.getTime() - 5000).toISOString();
      config = { mode: "onebot", enabled: true, host: "127.0.0.1", port: 17300, accessToken: makeToken(), allowGroup: false, officialAppId: "", officialAppSecret: "" };
      status = { running: true, connectedClients: 1, listening: "ws://127.0.0.1:17300/onebot/v11/ws", startedAt: at(today, 8, 2), lastEventAt: nowStamp(), selfId: "3888000000", lastError: null };
      bindings = [
        { id: 1, provider: "onebot", chatType: "private", groupId: 0, userId: 123456789, displayName: "小满妈妈", babyId: 1, babyName: "小满", createdAt: at(addDays(today, -5), 21, 10), lastActiveAt: nowStamp() },
        { id: 2, provider: "onebot", chatType: "group", groupId: 868668, userId: 987654321, displayName: "外婆", babyId: 1, babyName: "小满", createdAt: at(addDays(today, -2), 18, 30), lastActiveAt: at(today, 7, 32) },
      ];
      logs = [];
      const pushLog = (direction, peer, content, time) => logs.push({ id: logId++, direction, peer, content, createdAt: time });
      pushLog("system", "OneBot 连接", "机器人客户端已连接", at(today, 8, 1));
      pushLog("in", "QQ 123456789 · 小满妈妈", "查看今天", at(today, 8, 9));
      pushLog("out", "QQ 123456789 · 小满妈妈", `小满 · ${Number(today.slice(5, 7))}月${Number(today.slice(8, 10))}日 的记录\n🍼 奶量：310 ml（2 次瓶喂）\n🤱 亲喂：12 min（1 次 · 左侧）\n💧 小便：2 次 · 💩 大便：1 次\n\n💊 用药：1 次（维生素D3 1滴）\n\n—— 记录明细 ——\n07:45  奶量 160 ml\n08:21  奶量 150 ml\n...`, at(today, 8, 9));
      pushLog("in", "QQ 123456789 · 小满妈妈", "今天奶量 160ml 大便1次 小便2次", at(addDays(today, -1), 15, 22));
      pushLog("out", "QQ 123456789 · 小满妈妈", "已为小满记下 2 条记录 ✓\n· 奶量 160 ml\n· 小便 2 次 · 大便 1 次\n\n今天累计：奶量 160 ml · 小便 2 次 · 大便 1 次 · 用药 0 次\n发送「查看今天」可以查看全部记录。", at(addDays(today, -1), 15, 22));
    }

    if (mode === "demo") seedDemo();

    async function invoke(cmd, args = {}) {
      switch (cmd) {
        case "get_baby": return baby ? clone(baby) : null;
        case "create_baby": {
          baby = { id: 1, name: args.name, birthday: args.birthday, gender: args.gender, createdAt: nowStamp(), updatedAt: nowStamp() };
          return clone(baby);
        }
        case "update_baby": {
          baby = { ...baby, name: args.name, birthday: args.birthday, gender: args.gender, updatedAt: nowStamp() };
          return clone(baby);
        }
        case "get_day": {
          if (!baby) throw "还没有创建宝宝档案。";
          const dayRecords = sortDesc(byBaby().filter((r) => r.recordedAt.slice(0, 10) === args.date));
          return { date: args.date, summary: summaryFor(args.date, dayRecords), records: clone(dayRecords) };
        }
        case "get_daily_series": {
          const result = [];
          let cursor = args.startDate;
          while (cursor <= args.endDate) {
            const list = byBaby().filter((r) => r.recordedAt.slice(0, 10) === cursor);
            const s = summaryFor(cursor, list);
            result.push({ date: cursor, milkMl: s.milkMl, feedingCount: s.feedingCount, peeCount: s.peeCount, poopCount: s.poopCount, medicationCount: s.medicationCount });
            cursor = addDays(cursor, 1);
          }
          return clone(result);
        }
        case "get_growth_records": return clone(byBaby().filter((r) => r.kind === "growth").sort((a, b) => (a.recordedAt < b.recordedAt ? -1 : a.recordedAt > b.recordedAt ? 1 : a.id - b.id)));
        case "get_last_feeding": { const feeds = sortDesc(byBaby().filter((r) => r.kind === "feeding")); return feeds.length ? clone(feeds[0]) : null; }
        case "list_records": {
          let list = byBaby();
          if (args.kind) list = list.filter((r) => r.kind === args.kind);
          if (args.startDate) list = list.filter((r) => r.recordedAt.slice(0, 10) >= args.startDate);
          if (args.endDate) list = list.filter((r) => r.recordedAt.slice(0, 10) <= args.endDate);
          if (args.search) {
            const q = String(args.search).toLowerCase();
            list = list.filter((r) => (r.note || "").toLowerCase().includes(q) || (r.medName || "").toLowerCase().includes(q) || (r.dose || "").toLowerCase().includes(q));
          }
          return clone(sortDesc(list));
        }
        case "save_record": {
          const input = args.input;
          let record = input.id ? records.find((r) => r.id === input.id) : null;
          if (!record) {
            record = { id: nextId++, babyId: baby.id, kind: input.kind, source: "manual", createdAt: nowStamp(), recordedAt: input.recordedAt };
            records.push(record);
          }
          Object.assign(record, {
            kind: input.kind, recordedAt: input.recordedAt, weightKg: input.weightKg ?? null, heightCm: input.heightCm ?? null,
            amountMl: input.amountMl ?? null, nurseMin: input.nurseMin ?? null, side: input.side ?? null, peeCount: input.peeCount ?? null, poopCount: input.poopCount ?? null,
            medName: input.medName ?? null, dose: input.dose ?? null, note: input.note ?? "", updatedAt: nowStamp(),
          });
          return clone(record);
        }
        case "delete_record": records = records.filter((r) => r.id !== args.id); return null;
        case "get_cloud_status": return cloudStatus();
        case "save_cloud_connection": {
          if (cloudConfig.host !== args.host || cloudConfig.port !== args.port || cloudConfig.user !== args.user) { cloudConfig.revision = 0; cloudConfig.lastSyncAt = null; cloudConfig.lastSyncSha = null; cloudConfig.lastError = null; }
          cloudConfig.host = args.host; cloudConfig.port = args.port; cloudConfig.user = args.user; return cloudStatus();
        }
        case "set_cloud_mode": cloudConfig.mode = args.mode; return cloudStatus();
        case "test_cloud_connection": return clone({ revision: cloudConfig.revision, savedAt: cloudConfig.lastSyncAt, sha256: "mock-sha", size: 286720, device: "mock-pc", hasData: cloudConfig.revision > 0, recordCount: records.length });
        case "cloud_upload_now": { cloudConfig.revision += 1; cloudConfig.lastSyncAt = new Date().toISOString(); cloudConfig.lastSyncSha = "mock-sha"; return clone({ uploaded: true, alreadySynced: false, revision: cloudConfig.revision, savedAt: cloudConfig.lastSyncAt, localSha256: "mock-sha", size: 286720 }); }
        case "cloud_download_now": return clone({ revision: cloudConfig.revision, savedAt: cloudConfig.lastSyncAt, recordCount: records.length, localBackupPath: "C:\\mock\\before-restore.db" });
        case "get_app_info": return { version: "1.5.25", dbPath: "C:\\Users\\lklkq\\AppData\\Roaming\\com.baobaogrowth.desktop\\baby-growth.db", dataDir: "C:\\Users\\lklkq\\AppData\\Roaming\\com.baobaogrowth.desktop", babyCount: baby ? 1 : 0, recordCount: records.length };
        case "seed_demo_data": if (baby) throw "已经有宝宝档案了，不能再载入示例数据。"; seedDemo(); return clone(baby);
        case "clear_all_data": baby = null; records = []; bindings = []; logs = []; pending = null; config = { ...config, enabled: false }; status = { ...status, running: false, connectedClients: 0, listening: null, lastEventAt: null, selfId: null, lastError: null }; return null;
        case "get_bot_overview": {
          if (pending) { pending.expiresInSeconds = Math.max(0, Math.round((new Date(pending.expiresAt).getTime() - Date.now()) / 1000)); if (pending.expiresInSeconds <= 0) pending = null; }
          return clone({ config, status, bindings, logs, pendingCode: pending });
        }
        case "save_bot_config": {
          config = { ...args.config };
          if (config.enabled) {
            status = { running: true, connectedClients: status.running ? status.connectedClients : 0, listening: `ws://${config.host === "0.0.0.0" ? "127.0.0.1" : config.host}:${config.port}/onebot/v11/ws`, startedAt: nowStamp(), lastEventAt: status.lastEventAt, selfId: status.selfId, lastError: null };
          } else {
            status = { running: false, connectedClients: 0, listening: null, startedAt: null, lastEventAt: null, selfId: null, lastError: null }; pending = null;
          }
          return clone(status);
        }
        case "generate_bind_code": {
          pending = { code: String(Math.floor(100000 + Math.random() * 900000)), expiresAt: new Date(Date.now() + 300000).toISOString(), expiresInSeconds: 300 };
          return clone(pending);
        }
        case "remove_bot_binding": bindings = bindings.filter((b) => b.id !== args.id); return null;
      case "list_reminders": return [];
      case "cancel_reminder": return true;
      case "snooze_reminder": return true;
      case "list_checkups": return [];
      case "save_checkup": throw new Error("mock 未实现体检记录写入");
      case "delete_checkup": return null;
      case "import_checkup_file": throw new Error("mock 未实现附件导入");
      case "read_checkup_file": throw new Error("mock 没有这份附件");
      case "export_checkup_file": return null;
      case "export_checkups_zip": return [0, 0];
        case "plugin:dialog|open": return "C:/Users/lklkq/Downloads/baby-diary-2026-12-20.json";
        case "plugin:dialog|save": return "C:/Users/lklkq/Downloads/baby-diary-2026-12-20.json";
        case "preview_diary_import": return clone({
          babyName: "小满", birthDate: "2026-08-04", sex: "female", babyMatches: true,
          totalEntries: 728, duplicateEntries: 0, newEntries: 728,
          counts: { feed: 411, diaper: 203, supplement: 88, weight: 24, height: 2 },
          firstAt: "2026-11-18 02:30", lastAt: "2026-12-20 07:57", exportedAt: "2026-12-20T02:44:45.647Z", warnings: [],
        });
        case "export_diary_file": return { path: args.path || "C:/Users/lklkq/Downloads/baby-diary.json", fileName: "baby-diary.json", entryCount: records.length, byteCount: 163623 };
        case "import_diary_file": return { imported: args.mode === "merge" ? 728 : 728, skipped: 0, replaced: args.mode === "replace", totalRecords: records.length + 728, babyUpdated: args.mode === "replace" };
        default: throw new Error("mock: unknown command " + cmd);
      }
    }
    return { invoke, getState: () => clone({ baby, records, config, status, bindings, logs, pendingCode: pending }) };
  }

  window.__createBabyMock = createMock;
})();
