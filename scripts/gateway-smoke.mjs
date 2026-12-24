// Drives the REAL Tauri gateway (not the mock) through a OneBot v11 client.
// Usage: node scripts/gateway-smoke.mjs <config.json>
import fs from "node:fs";

const cfg = JSON.parse(fs.readFileSync(process.argv[2], "utf8"));
const ws = new WebSocket(`${cfg.url}?access_token=${encodeURIComponent(cfg.token)}`);
const queued = [];
const waiters = [];
const actions = [];

ws.addEventListener("message", (event) => {
  const data = JSON.parse(String(event.data));
  if (!data.action) return;
  actions.push(data);
  if (waiters.length) waiters.shift()(data);
  else queued.push(data);
});
const opened = new Promise((resolve, reject) => {
  ws.addEventListener("open", resolve, { once: true });
  ws.addEventListener("error", () => reject(new Error("WebSocket connection failed")), { once: true });
});
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
function nextAction(ms = 5000) {
  return new Promise((resolve, reject) => {
    if (queued.length) return resolve(queued.shift());
    const timer = setTimeout(() => reject(new Error("Timed out waiting for OneBot action")), ms);
    waiters.push((value) => { clearTimeout(timer); resolve(value); });
  });
}
async function say(userId, selfId, text) {
  const event = {
    post_type: "message", message_type: "private", sub_type: "friend",
    message_id: Math.floor(Math.random() * 1000000), user_id: userId, message: text, raw_message: text,
    font: 0, self_id: selfId, time: Math.floor(Date.now() / 1000),
    sender: { user_id: userId, nickname: "真机测试", sex: "unknown" },
  };
  ws.send(JSON.stringify(event));
  const action = await nextAction();
  return action;
}
function expect(condition, message) {
  if (!condition) throw new Error(message);
  console.log("PASS", message);
}
try {
  await opened;
  console.log("connected to the real gateway");
  const userId = cfg.userId;
  const selfId = 3888000000;
  ws.send(JSON.stringify({ post_type: "meta_event", meta_event_type: "lifecycle", sub_type: "connect", self_id: selfId, time: Math.floor(Date.now() / 1000) }));
  await sleep(200);

  let action = await say(userId, selfId, `绑定 ${cfg.code}`);
  expect(action.action === "send_private_msg" && action.params.user_id === userId, "binding reply targets the private chat");
  expect(String(action.params.message).includes("绑定成功"), "real gateway bound the QQ with the one-time code");

  action = await say(userId, selfId, "今天奶量200ml 大便1次 小便2次");
  expect(String(action.params.message).includes("已为小满记下 2 条记录"), "natural-language message was saved through the real backend");
  expect(String(action.params.message).includes("奶量 200 ml"), "record confirmation mentions milk 200 ml");

  action = await say(userId, selfId, "查看今天");
  const today = String(action.params.message);
  expect(today.includes("奶量：690 ml"), "real DB day total includes the new 200 ml feeding (690 ml)");
  expect(today.includes("小便：4 次") && today.includes("大便：2 次"), "real DB diaper totals updated through QQ");
  expect(today.includes("记录明细") && today.includes("备注"), "daily reply contains the detailed timeline");

  action = await say(userId, selfId, "成长趋势");
  expect(String(action.params.message).includes("最新体重：7.52 kg"), "growth trend query reads the real growth records");
  expect(String(action.params.message).includes("最新身高：65.3 cm"), "growth trend query reads the real height records");

  action = await say(userId, selfId, "今天天气真好");
  expect(String(action.params.message).includes("这句话我还没学会"), "chatter is not misread as a record");

  console.log(JSON.stringify({ actions: actions.length, replies: actions.map((a) => String(a.params.message).split("\n")[0]) }));
} catch (error) {
  console.error("GATEWAY SMOKE FAILED:", error.message);
  process.exitCode = 1;
} finally {
  ws.close();
}
