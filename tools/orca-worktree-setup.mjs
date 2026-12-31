import { execFileSync, spawnSync } from 'node:child_process';
import {
  copyFileSync, lstatSync, mkdirSync, mkdtempSync, realpathSync, renameSync, rmSync,
} from 'node:fs';
import { join } from 'node:path';

function run(command, args) {
  const result = spawnSync(command, args, { stdio: 'inherit' });
  if (result.error) throw result.error;
  if (result.signal) console.error(`${command} は ${result.signal} で終了しました。`);
  if (result.status !== 0) process.exit(result.status ?? 1);
}

function directoryExists(path) {
  const stat = lstatSync(path, { throwIfNoEntry: false });
  if (!stat) return false;
  if (!stat.isDirectory()) throw new Error(`実体のあるディレクトリが必要です。 ${path}`);
  return true;
}

function copyWindowsCaptureHeaders() {
  const gitDir = execFileSync('git', ['rev-parse', '--path-format=absolute', '--git-common-dir'], {
    encoding: 'utf8',
  }).trimEnd();
  const main = realpathSync(join(gitDir, '..'));
  const worktree = realpathSync('.');
  if (worktree === main) return;

  const name = 'windows-capture-headers';
  const cache = join(worktree, '.cache');
  const destination = join(cache, name);
  if (directoryExists(cache) && directoryExists(destination)) return;

  const sourceCache = join(main, '.cache');
  const source = join(sourceCache, name);
  const files = ['json.hpp', 'LICENSE.MIT'];
  if (!directoryExists(sourceCache) || !directoryExists(source) ||
      !files.every(file => lstatSync(join(source, file), { throwIfNoEntry: false })?.isFile())) {
    console.log('メインチェックアウトにコピー可能なキャプチャ用ヘッダーがそろっていません。必要な場合は python tools/mon_windows_capture_dependencies.py を実行してください。');
    return;
  }

  // コピーが中断されても、未完成のディレクトリを再実行時に流用しない。
  mkdirSync(cache, { recursive: true });
  const pending = mkdtempSync(join(cache, `${name}-`));
  try {
    for (const file of files) copyFileSync(join(source, file), join(pending, file));
    if (!directoryExists(destination)) renameSync(pending, destination);
  } finally {
    rmSync(pending, { recursive: true, force: true });
  }
}

run('node', ['tools/link-agent-skills.mjs']);
if (process.platform === 'win32') {
  // npm.cmd を実行するため、固定のコマンドを cmd.exe に渡す。
  run('cmd.exe', ['/d', '/c', 'npm ci --prefix app']);
  run('cargo', ['fetch', '--locked']);
  copyWindowsCaptureHeaders();
} else {
  run('bash', ['tools/orca-worktree-setup.sh']);
}
