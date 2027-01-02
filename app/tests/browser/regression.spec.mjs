import { test, expect } from "@playwright/test";
import { readFileSync } from "node:fs";
import { basename } from "node:path";
import { browserSuites, fixtureReadiness, knownFailures } from "../browser-suites.mjs";
import { applyMinutesFixtureTheme } from "../minutes-browser-helpers.js";
import { applyPlaybackFixtureTheme } from "../playback-browser-helpers.js";

const touchTest = test.extend({ hasTouch: true });

// Test titles are the suite names, so Playwright's --grep selects suites.
for (const [name, fixture, source] of browserSuites) {
  const run = name === "info" || name === "recognition-review" ? touchTest : test;
  run(name, async ({ page, baseURL, request }, info) => {
    test.fail(name in knownFailures, knownFailures[name]);
    // One virtual clock covers reloads and popup pages in this isolated context.
    // Time-window assertions advance it explicitly instead of sleeping on CI.
    // 性能検査は実時間とブラウザー本来の描画フレームを使う。
    if (name !== "transcript-tab-performance") await page.clock.install();
    page.setDefaultTimeout(name.startsWith("internal-logs-") ? 30_000 : 10_000);
    // Cold Vite module loads have a separate budget from control interactions.
    page.setDefaultNavigationTimeout(30_000);
    if (fixture === "browser-fixture.js" && process.env.MON_TRANSCRIPT_FORCE_VIRTUAL === "1") {
      await page.addInitScript(() => { window.monTranscriptVirtualizeThreshold = 0; });
    }
    const port = new URL(baseURL).port;
    const localPort = value => value.replaceAll("1420", port);
    const index = url => url.origin === baseURL && url.pathname === "/";
    // Fetch the transformed document once per test. Root navigations and
    // reloads use the prepared HTML without opening another Vite connection.
    const loadIndex = async () => {
      const response = await request.get(`${baseURL}/`);
      try {
        expect(response.ok()).toBe(true);
        return await response.text();
      } finally {
        await response.dispose();
      }
    };
    let indexHTML;
    const routeFixture = async (target, fixtureFile, { externalModule = false } = {}) => {
      indexHTML ??= await loadIndex();
      const script = externalModule
        ? `<script type="module" src="/tests/${fixtureFile}$1"></script>`
        : `<script type="module">await import("/tests/${fixtureFile}");</script>`;
      const body = indexHTML.replace(/<script type="module" src="\/src\/(?:main|bootstrap)\.tsx([^"]*)"><\/script>/u, script);
      expect(body, "Vite's test document must have an application entry script").not.toBe(indexHTML);
      await target.route(index, route => route.fulfill({ status: 200, contentType: "text/html", body }));
    };
    if (fixture) {
      await routeFixture(page.context(), fixture);
      await page.goto(`${baseURL}/${["vad-settings", "all-model-choices", "qwen35-models"].includes(name) ? "?official=1" : ""}`);
      if (fixtureReadiness[fixture]) await page.waitForFunction(key => !!window[key], fixtureReadiness[fixture]);
    }
    const capturePath = path => info.outputPath(basename(path));
    const screenshot = page.screenshot.bind(page);
    page.screenshot = options => screenshot({ ...options, path: capturePath(options.path) });
    const detailUI = {
      routeFixture,
      approveModelLicense: async () => {
        const dialog = page.getByRole("dialog", { name: "利用条件を確認", exact: true });
        const checkbox = dialog.getByRole("checkbox", { name: "モデルと実行エンジンの利用条件を確認しました。", exact: true });
        await expect(checkbox).not.toBeChecked();
        await checkbox.check();
        await dialog.getByRole("button", { name: /^(ダウンロードして使用|実行環境を更新して使用|VADを追加して使用|使用)$/ }).click();
        await dialog.waitFor({ state: "hidden" });
      },
      internalLogsScenario: name.startsWith("internal-logs-") ? name.slice("internal-logs-".length) : undefined,
      prepareClipboard: async () => {
        if (info.project.name === "chromium") await page.context().grantPermissions(["clipboard-read", "clipboard-write"]);
        else await page.context().addInitScript(() => {
          let copied = "";
          Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText: async text => { copied = text; }, readText: async () => copied } });
        });
      },
      openMeetingRow: async (title = "既存会議") => {
        const row = page.locator(".meeting-table tbody tr").filter({ has: page.locator(".meeting-name").filter({ hasText: title }) }).first();
        await row.waitFor();
        const trigger = row.locator(".meeting-row-actions").locator(":scope > button");
        if (await trigger.getAttribute("aria-expanded") !== "true") await trigger.click();
      },
      // 利用者がウィンドウへ戻る操作。会議一覧を表示中なら読み直す（直前の読み込みから1秒は重ねない）。
      returnToWindow: async () => {
        await page.clock.runFor(1100);
        await page.evaluate(() => window.dispatchEvent(new Event("focus")));
      },
      applyMinutesTheme: theme => applyMinutesFixtureTheme(page, theme),
      applyPlaybackTheme: theme => applyPlaybackFixtureTheme(page, theme),
      primaryModifier: process.platform === "darwin" ? "Meta" : "Control",
    };
    // Drivers are trusted, checked-in Node functions using visible controls.
    const driver = new Function(`return (${localPort(readFileSync(new URL(`../${source}`, import.meta.url), "utf8"))})`)();
    try {
      const result = await driver(page, capturePath, detailUI);
      const count = Array.isArray(result) ? result.length : result.passed ?? result.cases;
      expect(Number.isSafeInteger(count) && count > 0).toBe(true);
      if (Array.isArray(result.results)) expect(result.results).toHaveLength(count);
      await info.attach("assertions", { body: JSON.stringify(result), contentType: "application/json" });
    } finally { page.screenshot = screenshot; }
  });
}
