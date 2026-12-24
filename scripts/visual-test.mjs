import { chromium } from "playwright-core";
import path from "node:path";
import fs from "node:fs";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(__dirname, "..");
const shots = path.join(root, "screenshots");
fs.mkdirSync(shots, { recursive: true });
const baseUrl = process.env.PREVIEW_URL || "http://127.0.0.1:4173/";
const executablePath = process.env.BROWSER_EXE || "C:/Program Files/Google/Chrome/Application/chrome.exe";

const browser = await chromium.launch({
  headless: true,
  executablePath,
  args: ["--no-sandbox", "--disable-gpu", "--hide-scrollbars"],
});
const context = await browser.newContext({
  viewport: { width: 1360, height: 880 },
  deviceScaleFactor: 1.25,
  locale: "zh-CN",
  timezoneId: "Asia/Shanghai",
});
const page = await context.newPage();
const problems = [];
page.on("pageerror", (err) => problems.push("pageerror: " + err.message));
page.on("console", (msg) => {
  if (msg.type() === "error") problems.push("console: " + msg.text());
});

await page.addInitScript({ path: path.join(root, "scripts", "mock-tauri.js") });
await page.addInitScript(() => {
  window.__mock = window.__createBabyMock("empty");
  window.__TAURI_INTERNALS__ = { invoke: (cmd, args) => window.__mock.invoke(cmd, args) };
});

const shot = async (name) => {
  await page.waitForTimeout(350);
  await page.screenshot({ path: path.join(shots, name), animations: "disabled" });
  console.log("screenshot", name);
};
const nav = async (label) => {
  await page.locator(".sidebar-nav button").filter({ hasText: label }).click();
  await page.waitForTimeout(700);
};

await page.goto(baseUrl, { waitUntil: "networkidle" });
await page.getByRole("button", { name: /创建宝宝档案/ }).waitFor();
await shot("01-onboarding.png");

await page.getByRole("button", { name: /先用示例数据看看/ }).click();
await page.getByRole("heading", { name: /今天也在好好长大/ }).waitFor({ timeout: 8000 });
await page.locator(".last-feed-card").waitFor();
if (!(await page.locator(".last-feed-card").innerText()).includes("距离上次喝奶 / 吃饭")) {
  problems.push("dashboard last-feeding interval card missing");
}
await page.waitForTimeout(500);
if (await page.locator(".qq-promo").count()) {
  problems.push("QQ promo block is still on the Today page");
}
const digestText = await page.locator(".feeding-digest-card").innerText();
if (!digestText.includes("今日喂养") || !digestText.includes("亲喂时长")) {
  problems.push("feeding digest missing from Today page");
}
await shot("02-dashboard.png");

// Quick add a feeding with the modal.
await page.locator(".quick-actions button").filter({ hasText: "奶量" }).click();
await page.locator(".record-editor").waitFor();
await page.locator(".preset-chip").filter({ hasText: "180" }).click();
await shot("03-record-editor.png");
await page.getByRole("button", { name: /保存记录/ }).click();
await page.locator(".record-editor").waitFor({ state: "detached" });
await page.waitForTimeout(500);
if (!(await page.locator(".record-list").innerText()).includes("奶量 180 ml")) {
  problems.push("quick-added feeding record missing from timeline");
}
await shot("04-dashboard-after-save.png");

// Quick add a nursing session in minutes with a side.
await page.locator(".quick-actions button").filter({ hasText: "亲喂" }).click();
await page.locator(".record-editor").waitFor();
if ((await page.locator("#editor-nurse").count()) !== 1) {
  problems.push("nursing minutes input missing in feeding editor");
}
await page.locator("#editor-nurse").fill("12");
await page.locator(".side-chip").filter({ hasText: "左侧" }).click();
await page.getByRole("button", { name: /保存记录/ }).click();
await page.locator(".record-editor").waitFor({ state: "detached" });
await page.waitForTimeout(500);
const afterNursing = await page.locator(".record-list").innerText();
if (!afterNursing.includes("亲喂 12 min") || !afterNursing.includes("左侧")) {
  problems.push("quick-added nursing minutes/side record missing from timeline");
}
// Let the success toast fade before taking the remaining documentation shots.
await page.waitForTimeout(4000);

await nav("成长趋势");
await page.locator(".growth-chart").waitFor();
await shot("05-growth.png");
const point = page.locator(".growth-chart svg circle[role=button]").last();
if (await point.count()) {
  await point.hover();
  await page.waitForTimeout(250);
  await shot("05b-growth-tooltip.png");
}

await nav("全部记录");
await page.locator(".records-groups").waitFor();
await shot("06-records.png");

await nav("QQ 机器人");
await page.getByRole("heading", { name: "连接设置" }).waitFor();
await page.waitForTimeout(1200);
await shot("07-bot-top.png");
// Show the new official QQ Open Platform credentials panel.
await page.locator(".bot-mode-tab").filter({ hasText: "官方 QQ 机器人" }).click();
await page.waitForTimeout(400);
await shot("07b-bot-official.png");
await page.locator(".bot-mode-tab").filter({ hasText: "OneBot 网关" }).click();
await page.waitForTimeout(300);
await page.getByRole("button", { name: /^生成绑定码$/ }).click();
await page.locator(".bind-code-display").waitFor();
await page.locator(".main-scroll").evaluate((el) => el.scrollTo(0, 0));
await shot("08-bot-code.png");
await page.waitForTimeout(4000);
await page.locator(".main-scroll").evaluate((el) => el.scrollTo(0, el.scrollHeight));
await page.waitForTimeout(350);
await shot("09-bot-logs.png");

await page.locator(".sidebar-profile").click();
await page.getByRole("heading", { name: "宝宝档案", exact: true }).waitFor();
await page.waitForTimeout(500);
await shot("10-profile.png");
const cloudCard = page.locator(".cloud-card");
if (!(await cloudCard.innerText()).includes("本地 / 服务器存储")) {
  problems.push("server/local storage card missing from Profile");
}
await cloudCard.getByRole("button", { name: "测试连接" }).click();
await page.waitForTimeout(600);
if (!(await cloudCard.innerText()).includes("连接成功")) {
  problems.push("cloud storage test-connection feedback missing");
}
// Show the JSON import preview dialog (native dialog + Rust preview are mocked here).
await page.getByRole("button", { name: /^导入 JSON$/ }).click();
await page.locator(".diary-import-dialog").waitFor();
await page.waitForTimeout(400);
await shot("10b-profile-import-preview.png");
await page.locator(".diary-import-dialog").getByRole("button", { name: "取消", exact: true }).click();
await page.locator(".diary-import-dialog").waitFor({ state: "detached" });
await page.locator(".main-scroll").evaluate((el) => el.scrollTo(0, el.scrollHeight));
await page.waitForTimeout(350);
await shot("11-profile-bottom.png");

// Fresh visitor creates a profile: onboarding validation + empty dashboard.
const page2 = await context.newPage();
page2.on("pageerror", (err) => problems.push("page2 pageerror: " + err.message));
page2.on("console", (msg) => {
  if (msg.type() === "error") problems.push("page2 console: " + msg.text());
});
await page2.addInitScript({ path: path.join(root, "scripts", "mock-tauri.js") });
await page2.addInitScript(() => {
  window.__mock = window.__createBabyMock("empty");
  window.__TAURI_INTERNALS__ = { invoke: (cmd, args) => window.__mock.invoke(cmd, args) };
});
await page2.goto(baseUrl, { waitUntil: "networkidle" });
await page2.locator("#onboarding-name").fill("小满");
const today = new Date();
const bd = new Date(today.getFullYear(), today.getMonth(), today.getDate() - 46);
const bdKey = `${bd.getFullYear()}-${String(bd.getMonth() + 1).padStart(2, "0")}-${String(bd.getDate()).padStart(2, "0")}`;
await page2.locator("#onboarding-birthday").fill(bdKey);
await page2.locator(".gender-option").filter({ hasText: "女孩" }).click();
await page2.waitForTimeout(250);
await page2.screenshot({ path: path.join(shots, "12-onboarding-filled.png"), animations: "disabled" });
await page2.getByRole("button", { name: /创建宝宝档案/ }).click();
await page2.getByRole("heading", { name: /今天也在好好长大/ }).waitFor({ timeout: 5000 });
await page2.waitForTimeout(700);
await page2.screenshot({ path: path.join(shots, "13-empty-dashboard.png"), animations: "disabled" });

console.log(JSON.stringify({ problems, screenshots: fs.readdirSync(shots).filter((name) => name.endsWith(".png")) }, null, 2));
await browser.close();
if (problems.length) process.exitCode = 1;
