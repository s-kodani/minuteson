import test from "node:test";
import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
const main=readFileSync(new URL("../src/main.tsx",import.meta.url),"utf8");
const editor=readFileSync(new URL("../src/main-shells/meeting-editor-shell.tsx",import.meta.url),"utf8");
test("meeting title editing has its own guarded modal instead of management sections",()=>{
  assert.doesNotMatch(main + editor,/<h2>録音セッション|<h3>会議情報|className="rename-form"/);
  assert.match(main,/className="topbar-title"><h1[^\n]*label="会議名を変更" icon="edit"/);
  assert.match(main,/<MeetingRenameDialog open=\{renameOpen && !!selectedMeeting\} busy=\{meetingBusy\}/);
  assert.match(editor,/<CommonModal open=\{open\} blocked=\{busy\}/);
  assert.match(main,/expectedLockVersion: selectedMeeting.lockVersion/);
  assert.match(main,/!renameOpen \|\| meetingBusy \|\| selectedWriteLocked \|\| !renameTitle.trim\(\)/);
});
test("navigation has no routine progress toast and settings gear is 28px in the shared 20px slot",()=>{
  assert.doesNotMatch(main,/navigation-progress|編集の保存を確認中|操作を実行中/);
  assert.doesNotMatch(main,/navigationBusy && <(?:p|span) role="status"/);
  assert.match(main,/settings-nav-glyph.*ActionIcon name="gear"/);
  const css=readFileSync(new URL("../src/prototype-alignment.css",import.meta.url),"utf8");
  assert.match(css,/\.settings-nav-glyph \{[^}]*align-items: center; justify-content: center; flex: 0 0 20px; width: 20px; height: 28px;/);
  assert.match(css,/\.settings-nav-glyph \.action-icon \{ flex: none; width: 28px; height: 28px;/);
  const theme=readFileSync(new URL("../src/theme.tsx",import.meta.url),"utf8");
  assert.doesNotMatch(theme,/本文と再生の表示設定|保存済み表示設定を再読込/);
});
test("rename input inherits flat rounded modal fields without resizing non-text controls",()=>{
  const css=readFileSync(new URL("../src/prototype-alignment.css",import.meta.url),"utf8");
  assert.match(css,/\.common-modal input:not\(\[type=checkbox\]\):not\(\[type=radio\]\):not\(\[type=range\]\):not\(\[type=file\]\):not\(\[type=hidden\]\):not\(\[type=button\]\):not\(\[type=submit\]\) \{[^}]*box-sizing:border-box[^}]*min-height:40px[^}]*border:1px solid var\(--input-border\); border-radius:8px;[^}]*background:var\(--surface\); color:var\(--text\)/);
});
