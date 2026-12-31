// Claude Codeは.claude/skillsだけを読むため、正本の.agents/skillsへのリンクを作る。
// WindowsのGitはシンボリックリンクを既定で復元しないので、Gitでは管理せず各チェックアウトで作る。
import { lstatSync, mkdirSync, realpathSync, rmSync, symlinkSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = dirname(dirname(fileURLToPath(import.meta.url)));
const source = join(root, '.agents', 'skills');
const link = join(root, '.claude', 'skills');

function pointsToSource() {
  try {
    return realpathSync(link) === realpathSync(source);
  } catch (error) {
    if (error.code === 'ENOENT') return false; // フォルダーの移動などでリンク先がなくなっている。
    throw error;
  }
}

const stat = lstatSync(link, { throwIfNoEntry: false });
if (stat && !stat.isSymbolicLink()) {
  throw new Error(`リンクではないファイルかフォルダーがあります。中身を確認して移動してから、もう一度実行してください。 ${link}`);
}
if (!stat || !pointsToSource()) {
  if (stat) rmSync(link);
  mkdirSync(dirname(link), { recursive: true });
  // Windowsでは管理者権限が不要なジャンクションを使う。ジャンクションのリンク先は絶対パスになる。
  if (process.platform === 'win32') symlinkSync(source, link, 'junction');
  else symlinkSync(join('..', '.agents', 'skills'), link);
}
console.log('.claude/skills から .agents/skills を参照できます。');
