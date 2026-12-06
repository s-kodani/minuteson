// 静的解析（ESLint）の設定。標準の推奨設定（@eslint/js と typescript-eslint の recommended）に従う。
// 手順と、規則を外す・版を上げる条件は docs/guides/development-workflow.md の「静的解析」を参照する。
import js from "@eslint/js";
import { defineConfig, globalIgnores } from "eslint/config";
import globals from "globals";
import tseslint from "typescript-eslint";

export default defineConfig([
  // 生成物と、別の言語・別の検査で扱うフォルダーは対象外にする。
  globalIgnores([
    "dist/**",
    "node_modules/**",
    "playwright-report/**",
    "src-tauri/**",
    "src/generated/**",
    "test-results/**",
  ]),
  js.configs.recommended,
  tseslint.configs.recommended,
  { files: ["src/**"], languageOptions: { globals: globals.browser } },
  { files: ["tests/**"], languageOptions: { globals: { ...globals.browser, ...globals.node } } },
  { files: ["scripts/**", "*.config.*"], languageOptions: { globals: globals.node } },
  {
    // 先頭が `_` の未使用は意図した無視として扱う（tsc の noUnusedParameters と同じ扱い）。
    // 残余の分割代入（`const { a, ...rest }`）で取り除くだけの値も対象外にする。
    rules: {
      "@typescript-eslint/no-unused-vars": [
        "error",
        {
          argsIgnorePattern: "^_",
          varsIgnorePattern: "^_",
          destructuredArrayIgnorePattern: "^_",
          caughtErrorsIgnorePattern: "^_",
          ignoreRestSiblings: true,
        },
      ],
      // 空の catch は、失敗を無視する意図の書き方として使う。
      "no-empty": ["error", { allowEmptyCatch: true }],
    },
  },
  {
    // 画面の入力検証が、制御文字を拒否するために正規表現で制御文字を指定する。
    files: ["src/**"],
    rules: { "no-control-regex": "off" },
  },
  {
    // 試験では、モックや断片のために any を使う。
    files: ["tests/**"],
    rules: { "@typescript-eslint/no-explicit-any": "off" },
  },
  {
    // tests/*.js のブラウザ用の断片は、page.evaluate に渡す `async (page) => {…}` のような
    // 式として評価される。文としては使われない式が正しい。
    files: ["tests/**/*.js"],
    rules: { "no-unused-expressions": "off", "@typescript-eslint/no-unused-expressions": "off" },
  },
]);
