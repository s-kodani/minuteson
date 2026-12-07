import { defineConfig } from "@playwright/test";

const port = Number(process.env.MON_BROWSER_PORT ?? 1420);
if (!Number.isSafeInteger(port) || port < 1 || port > 65535) throw Error("Invalid MON_BROWSER_PORT");
// Other ports keep their artifacts apart so concurrent runs cannot overwrite each other.
const output = port === 1420 ? "../output/playwright" : `../output/playwright/port-${port}`;
const baseURL = `http://127.0.0.1:${port}`;
// Opt in to both engines locally without doubling every normal/CI run.
const requested = process.env.MON_BROWSER_BROWSERS?.split(",") ?? [process.platform === "darwin" ? "webkit" : "chromium"];
if (!requested.length || requested.some(browser => !["webkit", "chromium"].includes(browser))) throw Error("Invalid MON_BROWSER_BROWSERS");
// WebKit is the macOS engine (WKWebView). Playwright's WebKit build for Windows has no Web Audio
// (AudioContext is undefined), so the playback checks fail there for a reason unrelated to the app,
// which uses WebView2 (Chromium) on Windows. CI runs WebKit only on macOS and Chromium on Windows.
const browsers = requested.filter(browser => browser !== "webkit" || process.platform === "darwin");
if (!browsers.length) throw Error("WebKit runs only on macOS; use chromium on this OS (MON_BROWSER_BROWSERS=chromium)");
if (browsers.length < requested.length) console.warn("Skipping webkit: it is available only on macOS.");
export default defineConfig({
  testDir: "./tests/browser",
  timeout: 120_000,
  expect: { timeout: 10_000 },
  fullyParallel: true,
  workers: process.env.CI ? 2 : 1,
  // Failed tests run once more after all others, one at a time. A pass on that
  // retry is "flaky" and still fails the run.
  retries: 1,
  retryStrategy: "isolated",
  failOnFlakyTests: true,
  // Stop and report before the 45-minute CI job limit cancels the artifacts.
  globalTimeout: process.env.CI ? 30 * 60_000 : 0,
  forbidOnly: !!process.env.CI,
  outputDir: `${output}/results`,
  reporter: [...(process.env.GITHUB_ACTIONS ? [["github"]] : []), ["list"], ["html", { outputFolder: `${output}/report`, open: "never" }], ["json", { outputFile: `${output}/results.json` }]],
  // Only retries record a trace. Successful cases avoid thousands of DOM
  // snapshots, including the 1,000-row log history.
  use: { baseURL, viewport: { width: 1200, height: 900 }, trace: "on-first-retry", screenshot: "only-on-failure" },
  projects: browsers.map(browser => ({ name: browser, use: {
    browserName: browser,
    // Chromium headless otherwise suppresses even CSS-styled scrollbars.
    ...(browser === "chromium" ? { launchOptions: { ignoreDefaultArgs:["--hide-scrollbars"] } } : {}),
  } })),
  webServer: { command: `npm run dev -- --port ${port}`, url: baseURL, reuseExistingServer: !process.env.CI, timeout: 30_000 },
});
