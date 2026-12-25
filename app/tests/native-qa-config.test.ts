import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const json = (path: string) => JSON.parse(readFileSync(new URL(path, import.meta.url), "utf8"));
const production = json("../src-tauri/tauri.conf.json");
const qa = json("../src-tauri/tauri.qa.conf.json");
const macos = json("../src-tauri/tauri.macos.conf.json");
const pkg = json("../package.json");

test("native QA uses an explicit distinct bundle identifier and visible app name", () => {
  assert.equal(qa.identifier, "jp.mon.desktop.qa");
  assert.notEqual(qa.identifier, production.identifier);
  assert.equal(qa.productName, "MinutesOn QA");
  assert.notEqual(qa.productName, production.productName);
});
test("QA windows preserve production roles, routing and native presentation except titles", () => {
  const withoutTitle = ({ title, ...window }: Record<string, unknown>) => window;
  assert.deepEqual(qa.app.windows.map(withoutTitle), production.app.windows.map(withoutTitle));
  assert.ok(qa.app.windows.every((window: { title: string }) => window.title.startsWith("MinutesOn QA")));
});
test("QA does not override storage paths, security, permissions, helpers or signing", () => {
  assert.deepEqual(Object.keys(qa).sort(), ["$schema", "app", "identifier", "productName"]);
  assert.deepEqual(Object.keys(qa.app), ["windows"]);
  assert.equal(macos.bundle.active, true);
  assert.equal(macos.bundle.resources["../../probes/macos-capture/.build/MONCaptureProbe.app"], "MONCaptureProbe.app");
  assert.equal(macos.bundle.macOS.minimumSystemVersion, "15.0");
});
test("macOS keeps the main window's scripts running while it is hidden or minimized (#443)", () => {
  // WKWebView suspends a hidden or minimized page after about four minutes by
  // default. Analysis publication and bulk deletion run in this page.
  for (const config of [production, qa]) {
    const main = config.app.windows.find((window: { label: string }) => window.label === "main");
    assert.equal(main.backgroundThrottling, "throttle");
  }
});
test("QA script builds with the QA flavor without launching or invoking CI", () => {
  assert.equal(pkg.scripts["tauri:qa:build"], "tauri build --config src-tauri/tauri.qa.conf.json");
  assert.equal(pkg.scripts.tauri, "tauri");
});

test("all macOS flavors declare recording privacy purposes on the responsible parent app", () => {
  assert.equal(macos.bundle.macOS.infoPlist, "release-entitlements/Info.plist");
  const purposes = readFileSync(new URL(`../src-tauri/${macos.bundle.macOS.infoPlist}`, import.meta.url), "utf8");
  for (const key of ["NSMicrophoneUsageDescription", "NSAudioCaptureUsageDescription"]) {
    assert.match(purposes, new RegExp(`<key>${key}</key>\\s*<string>[^<]+</string>`, "u"));
  }
  // This is a usage declaration, not an entitlement or an OS permission grant.
  assert.doesNotMatch(purposes, /com\.apple\.security/);
});

test("the responsible parent app permits audio input under Hardened Runtime without granting OS consent", () => {
  assert.equal(macos.bundle.macOS.entitlements, "release-entitlements/main.plist");
  const entitlements = readFileSync(new URL(`../src-tauri/${macos.bundle.macOS.entitlements}`, import.meta.url), "utf8");
  assert.match(entitlements, /<key>com\.apple\.security\.device\.audio-input<\/key>\s*<true\s*\/>/u);
  assert.doesNotMatch(entitlements, /get-task-allow|disable-library-validation|allow-unsigned-executable-memory|allow-jit/u);
  // TCC consent remains an OS/user decision; do not reset it or auto-retry requests.
  const release = json("../src-tauri/tauri.release.conf.json");
  assert.equal(release.bundle.macOS.entitlements, undefined);
});

test("neither platform package carries programs that only checked an installation", () => {
  const windows = json("../src-tauri/tauri.windows.bundle.conf.json");
  for (const config of [macos, windows]) {
    for (const [source, destination] of Object.entries(config.bundle.resources)) {
      assert.doesNotMatch(`${source} ${destination}`, /speaker-embedding|embedding-index|asr-runtime|asr-index|llvm-openmp|whisper-runtime/);
    }
  }
});

test("native macOS packaging includes the diarization helper at the runtime resource path", () => {
  assert.equal(macos.bundle.resources["../../probes/diarization-helper/.build/mon-diarization-helper"], "mon-diarization-helper");
  const build = readFileSync(new URL("../build-macos.sh", import.meta.url), "utf8");
  assert.ok(build.includes('probes/diarization-helper/build.sh" --out-dir "$app_dir/../probes/diarization-helper/.build"'));
  const runtime = readFileSync(new URL("../../crates/mon-processing/src/diarization/nemo/helper.rs", import.meta.url), "utf8");
  assert.ok(runtime.includes('contents.join("Resources/mon-diarization-helper")'));
});

test("native app packaging explicitly builds the capture helper in release and installs that same configuration", () => {
  const build = readFileSync(new URL("../build-macos.sh", import.meta.url), "utf8");
  assert.match(build, /^"\$app_dir\/\.\.\/probes\/macos-capture\/build-bundle\.sh" --configuration release --disable-sandbox$/m);
  const bundle = readFileSync(new URL("../../probes/macos-capture/build-bundle.sh", import.meta.url), "utf8");
  assert.ok(bundle.includes('swift build "$@"'));
  assert.ok(bundle.includes('binary_dir=$(swift build --show-bin-path "$@")'));
  assert.ok(bundle.includes('install -m 755 "$binary_dir/mon-macos-capture"'));
});

test("capture package keeps its CLI entry point out of the core imported by both test runners", () => {
  const pkg = readFileSync(new URL("../../probes/macos-capture/Package.swift", import.meta.url), "utf8");
  assert.ok(pkg.includes('.executable(name: "mon-macos-capture", targets: ["MONMacOSCaptureCLI"])'));
  assert.ok(pkg.includes('.executableTarget(name: "MONMacOSCaptureCLI", dependencies: ["MONMacOSCapture"])'));
  assert.match(pkg, /\.target\(\s*name: "MONMacOSCapture"/);
  const core = readFileSync(new URL("../../probes/macos-capture/Sources/MONMacOSCapture/App.swift", import.meta.url), "utf8");
  assert.doesNotMatch(core, /^@main$/m);
  const entry = readFileSync(new URL("../../probes/macos-capture/Sources/MONMacOSCaptureCLI/App.swift", import.meta.url), "utf8");
  assert.match(entry, /^@main$/m);
  assert.ok(entry.includes("await CaptureCommand.run()"));
});

test("distribution preparation is explicit, production-only and leaves QA/default signing unchanged", () => {
  const release = json("../src-tauri/tauri.release.conf.json");
  assert.deepEqual(Object.keys(release).sort(), ["$schema", "bundle"]);
  assert.equal(production.identifier, "jp.mon.desktop");
  assert.equal(qa.identifier, "jp.mon.desktop.qa");
  assert.deepEqual(release.bundle.targets, ["app"]);
  assert.equal(release.bundle.macOS.signingIdentity, "-");
  assert.equal(macos.bundle.macOS.signingIdentity, "-");
  assert.equal(release.bundle.macOS.infoPlist, "release-entitlements/Info.plist");
  assert.equal(pkg.scripts["tauri:release:build"], "python3 ../tools/mon_macos_release.py");
});

test("macOS packages offline dependency texts and an explicit unreviewed inventory without adding UI", () => {
  assert.equal(macos.bundle.resources["../../.cache/third-party-notices/THIRD_PARTY_NOTICES.txt"], "THIRD_PARTY_NOTICES.txt");
  assert.equal(macos.bundle.resources["../../.cache/third-party-notices/third-party-inventory.json"], "third-party-inventory.json");
  const build = readFileSync(new URL("../build-macos.sh", import.meta.url), "utf8");
  assert.match(build, /^python3 "\$app_dir\/\.\.\/tools\/mon_third_party_notices\.py"$/m);
});
