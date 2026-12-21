const { existsSync } = require('node:fs');
const { createRequire } = require('node:module');
const { homedir } = require('node:os');
const path = require('node:path');

const fromUi = createRequire(path.resolve(__dirname, '../../ui/package.json'));
const bundled = path.join(
    homedir(), '.cache', 'codex-runtimes', 'codex-primary-runtime',
    'dependencies', 'node', 'node_modules', 'playwright-core',
);
const candidates = [process.env.PLAYWRIGHT_MODULE, 'playwright', 'playwright-core', bundled];
const hasPlaywright = candidates.filter(Boolean).some(candidate => {
    try {
        return Boolean(fromUi.resolve(candidate));
    } catch {
        return false;
    }
});

if (!hasPlaywright) {
    console.error('找不到本地 Playwright 或 playwright-core。请将 PLAYWRIGHT_MODULE 指向已有的模块。');
    process.exitCode = 1;
} else if (process.env.CHROMIUM_EXECUTABLE && !existsSync(process.env.CHROMIUM_EXECUTABLE)) {
    console.error('CHROMIUM_EXECUTABLE 指向的 Chromium 可执行文件不存在。');
    process.exitCode = 1;
}
