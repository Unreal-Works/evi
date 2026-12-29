import { chromium, firefox, webkit } from 'playwright';
import { spawn, execFileSync } from 'node:child_process';
import fs from 'node:fs'; import os from 'node:os'; import path from 'node:path';
const repo = process.cwd(), win = process.platform === 'win32', mac = process.platform === 'darwin';
const evi = path.join(repo, 'built/evi' + (win ? '.exe' : ''));
const shots = path.join(repo, 'shots'); fs.mkdirSync(shots, { recursive: true });
const demo = path.join(repo, 'examples/demo'), shared = path.join(demo, 'src/shared');
const home = os.homedir();
const roblox = win ? path.join(process.env.LOCALAPPDATA, 'Roblox') : mac ? path.join(home, 'Documents/Roblox')
  : path.join(home, '.var/app/org.vinegarhq.Vinegar/data/vinegar/prefixes/studio/drive_c/users/me/AppData/Local/Roblox');
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const tool = `
if #game:GetService("ReplicatedStorage"):GetChildren() == 0 or game:GetService("RunService"):IsRunning() then return end
print("TRIAL runs")
task.spawn(function() while task.wait(5) do print("TRIAL tick") end end)
local shared = game:GetService("ReplicatedStorage").src.shared
shared.ChildAdded:Connect(function(c) print("TRIAL added " .. c.Name) end)
shared.ChildAdded:Connect(function(c) if c.Name ~= "fromDisk" then return end task.wait(2) local m = Instance.new("ModuleScript") m.Name = "madeInBrowser" m.Source = "return 1\\n" m.Parent = shared end)
`;
fs.mkdirSync(path.join(roblox, 'Plugins/Tools'), { recursive: true });
fs.writeFileSync(path.join(roblox, 'Plugins/Tools/my tool ü.lua'), tool);
const store = path.join(roblox, '9/InstalledPlugins/123456/7'); fs.mkdirSync(store, { recursive: true });
fs.mkdirSync('../trial/p', { recursive: true });
fs.writeFileSync('../trial/p/init.server.lua', 'print("TRIAL store plugin")');
fs.writeFileSync('../trial/p.project.json', '{"name":"P","tree":{"$path":"p"}}');
execFileSync(evi, ['tool', 'rojo', 'build', path.resolve('../trial/p.project.json'), '-o', path.join(store, 'Plugin.rbxm')], { stdio: 'inherit' });
const list = () => fs.readdirSync(roblox, { recursive: true }).sort().join('|');
const before = list();
try { execFileSync(evi, ['sync'], { cwd: demo, stdio: 'inherit' }); } catch (e) { console.log('sync', e.message); }
fs.appendFileSync(path.join(demo, 'evi.toml'), '\n[rustudio]\nexperimental_web = { enabled = true }\n');
let log = '';
const dev = spawn(evi, ['dev'], { cwd: demo, env: { ...process.env, NO_COLOR: '1' } });
for (const s of [dev.stdout, dev.stderr]) s.on('data', (d) => { log += d; });
const until = async (what, check, ms = 60000) => { const t = Date.now(); while (Date.now() - t < ms) { if (await check()) return Date.now() - t; await wait(100); } return null; };
await until('listening', () => log.includes('is at'), 240000);
console.log(log);
const gl = ['--ignore-gpu-blocklist', '--enable-unsafe-swiftshader'];
const chrome = (channel, args = []) => () => chromium.launch({ channel, args: [...gl, ...args] });
const linux = !win && !mac;
const all = [
  ['chrome with a warm cache', chrome('chrome'), { twice: true }],
  ...(win ? [['edge', chrome('msedge')]] : []),
  ...(linux ? [['no extra', chrome('chrome'), { query: '?extra=0' }], ['chrome', chrome('chrome')]] : []),
  ...(mac ? [['chrome', chrome('chrome')], ['firefox', () => firefox.launch()], ['webkit', () => webkit.launch()]] : []),
];
for (const [name, launch, options = {}] of all) {
  for (const f of ['fromDisk', 'madeInBrowser']) fs.rmSync(path.join(shared, f + '.luau'), { force: true });
  fs.rmSync(path.join(demo, 'build'), { recursive: true, force: true });
  await wait(1000);
  let b; try { b = await launch(); } catch (e) { console.log(name, 'no launch', e.message.slice(0, 200)); continue; }
  const lines = []; const t0 = Date.now(); const has = (s) => () => lines.some((l) => l.includes(s));
  const say = (l) => lines.push(`${((Date.now() - t0) / 1000).toFixed(1)} ${l}`);
  try {
    const context = await b.newContext({ viewport: { width: 1400, height: 850 } });
    if (options.twice) { const first = await context.newPage(); await first.goto('http://127.0.0.1:34872/rustudio/'); await wait(30000); await first.close(); }
    const page = await context.newPage();
    if (options.plain || options.noPlugins) await page.route((u) => u.pathname === '/rustudio/', async (r) => {
      const answer = await r.fetch(); let body = await answer.text();
      if (options.plain) body = body.replace(/<script id="evi-session"[\s\S]*?<\/script>\s*<script>[\s\S]*?<\/script>/, '');
      else body = body.replace(/"plugins":\[.*?\],"version"|"plugins":\[.*?\]/, (m) => m.endsWith('version"') ? '"plugins":[],"version"' : '"plugins":[]');
      await r.fulfill({ response: answer, body });
    });
    if (options.block) await page.route(/rbxcdn|roblox\.com/, (r) => r.abort());
    page.on('console', (m) => say((m.type() === 'error' && /panic/.test(m.text()) ? '!! ' : '') + m.text().replace(/%c|color:[^ ]*( [a-z-]+:[^;]+;?)*/g, '').slice(0, /panic/.test(m.text()) ? 4000 : 300)));
    page.on('pageerror', (e) => { if (!/Module terminated/.test(String(e))) say('!! PAGEERR ' + String(e.stack).slice(0, 2500)); });
    page.on('crash', () => say('PAGE CRASH'));
    page.on('request', (r) => { if (/\/(evi|api|rustudio\/(evi|stream))\//.test(r.url()) && !/assets|png/.test(r.url())) say('REQ ' + r.method() + ' ' + r.url().slice(0, 140)); });
    page.on('websocket', (w) => { say('WS open'); w.on('framereceived', (f) => say('WS got ' + f.payload.length)); w.on('close', () => say('WS close')); });
    await page.addInitScript(() => {
      window.__frames = 0; const count = () => { window.__frames++; requestAnimationFrame(count); }; requestAnimationFrame(count);
      addEventListener('webglcontextlost', () => console.log('CONTEXT LOST'), true);
      const c = document.createElement('canvas').getContext('webgl2'); const d = c?.getExtension('WEBGL_debug_renderer_info');
      console.log('GPU ' + (d ? c.getParameter(d.UNMASKED_RENDERER_WEBGL) : c) + ' webgpu ' + !!navigator.gpu);
    });
    const logAt = log.length;
    await page.goto('http://127.0.0.1:34872/rustudio/' + (options.query ?? ''));
    let last = 0; const rate = setInterval(async () => { const f = await Promise.race([page.evaluate(() => window.__frames).catch(() => -1), wait(4500).then(() => 'busy')]); say('FRAMES ' + (typeof f === 'number' ? f - last : f)); if (typeof f === 'number') last = f; }, 5000);
    const r = { name, version: b.version() };
    r.opened = await until('', has('Opened game.rbxl'), options.plain ? 25000 : 60000);
    r.connected = await until('', has('syncback watcher'), 120000);
    await wait(3000);
    fs.writeFileSync(path.join(shared, 'fromDisk.luau'), 'return 1\n'); say('WROTE fromDisk');
    r.fromDisk = await until('', has('TRIAL added fromDisk'), 30000);
    r.toDisk = await until('', () => fs.existsSync(path.join(shared, 'madeInBrowser.luau')), 40000);
    await page.keyboard.press('Control+s'); say('PRESSED save');
    r.saved = await until('', () => log.slice(logAt).includes('saved'), 30000);
    if (r.saved !== null) { const f = fs.readFileSync(path.join(demo, 'build/game.rbxl')); r.file = f.subarray(0, 8).toString('latin1') + ' ' + f.length; }
    r.local = has('TRIAL runs')(); r.store = has('TRIAL store plugin')();
    r.problem = await page.evaluate(() => document.getElementById('evi-problem')?.textContent ?? null);
    r.overlay = await page.evaluate(() => document.getElementById('loading_overlay')?.textContent?.slice(0, 200) ?? null);
    clearInterval(rate);
    console.log('RESULT', JSON.stringify(r));
  } catch (e) { console.log(name, 'failed', e.message.slice(0, 400)); }
  console.log(lines.filter((l) => l.includes('!!') || !/FRAMES 300|ERR_FAILED|REQ|preload|gpu\]|icon|status of 4|glyph|could not be downloaded|GL Driver|Unable to load|TypeError|at window|at __wbg/.test(l)).slice(0, 110).map((l) => '  | ' + l).join('\n'));
  await b.close().catch(() => {});
}
console.log(log.slice(-3000));
console.log('Studio folder unchanged', before === list());
dev.kill(); process.exit(0);
