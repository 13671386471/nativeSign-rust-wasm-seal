/* 验证 toast 居中展示：截三张图对比
   1. 未签文档打开 → toast 居中
   2. 已签文档 → 只读提示 toast 居中
   3. 弹窗（设置）打开时 → toast 仍在最上层且居中
*/
import { launch, freshProfile, sleep, waitFor } from './cdp.mjs';
import { writeFileSync, mkdirSync } from 'node:fs';

const URL = process.env.TEST_URL || 'http://127.0.0.1:8123/index.html';
const OUT = 'D:/workspace/self/rust-wasm-seal/.tmp';
mkdirSync(OUT, { recursive: true });

const browser = await launch({ width: 1440, height: 900, profileDir: freshProfile('toast'), port: 9550 });
const page = await browser.newPage();
await page.send('Page.navigate', { url: URL });
await waitFor(async () => (await page.eval('!!window._wasmReady && !!window.__app').catch(() => false)),
  { timeout: 60000, label: 'engine ready' });

const shot = async (n) => {
  const r = await page.send('Page.captureScreenshot', { format: 'png' });
  writeFileSync(`${OUT}/${n}.png`, Buffer.from(r.data, 'base64'));
};

const toastGeom = () => page.eval(`(() => {
  const t = document.getElementById('toast');
  const r = t.getBoundingClientRect();
  return JSON.stringify({
    visible: t.classList.contains('show'),
    cx: Math.round(r.left + r.width / 2),
    cy: Math.round(r.top + r.height / 2),
    vw: window.innerWidth, vh: window.innerHeight,
    dx: Math.round(Math.abs((r.left + r.width / 2) - window.innerWidth / 2)),
    dy: Math.round(Math.abs((r.top + r.height / 2) - window.innerHeight / 2)),
    z: getComputedStyle(t).zIndex,
    pe: getComputedStyle(t).pointerEvents,
    textAlign: getComputedStyle(t).textAlign
  });
})()`);

const load = (path, name) => page.eval(`(async () => {
  const res = await fetch(${JSON.stringify(path)});
  const buf = await res.arrayBuffer();
  await window.__app.loadDocument(new File([buf], ${JSON.stringify(name)}));
  await new Promise(r => setTimeout(r, 400));
})()`);

console.log('=== 1. 已签文档只读提示 ===');
await load('/.tmp/signed_sample.pdf', 'signed_sample.pdf');
let g = JSON.parse(await toastGeom());
console.log(g);
await shot('70-toast-center-signed');

console.log('\n=== 2. 自定义长文案 ===');
await page.eval(`window.__toastTest && null`);
await page.eval(`(() => {
  const t = document.getElementById('toast');
  t.textContent = '这是一条较长的提示语，用来验证换行之后依然保持水平垂直双向居中，不会因为宽度变化而偏到一边去';
  t.classList.add('show');
  return 1;
})()`);
await sleep(250);
g = JSON.parse(await toastGeom());
console.log(g);
await shot('71-toast-center-long');

console.log('\n=== 3. 弹窗打开时 toast 仍居中最上层 ===');
// 先切到未签文档，设置按钮才可用（只读态下会被拦）
await load('/test_helvetica.pdf', 'test_helvetica.pdf');
await page.eval(`(() => {
  document.getElementById('toast').classList.remove('show');
  document.getElementById('btnSettings').click();
  return 1;
})()`);
await sleep(300);
const maskOpen = await page.eval(`document.getElementById('settingsMask').classList.contains('open')`);
await page.eval(`(() => {
  const t = document.getElementById('toast');
  t.textContent = '弹窗打开时的提示';
  t.classList.add('show');
  return 1;
})()`);
await sleep(250);
g = JSON.parse(await toastGeom());

// 逐点命中测试：toast 中心点上最顶层元素必须是 toast 本身
// （pointer-events:none 时 elementFromPoint 会返回下层元素，所以改为比较 z-index 层级）
const topMost = await page.eval(`(() => {
  const t = document.getElementById('toast');
  const mask = document.getElementById('settingsMask');
  return JSON.stringify({
    toastZ: parseInt(getComputedStyle(t).zIndex, 10),
    maskZ: parseInt(getComputedStyle(mask).zIndex, 10),
    toastPE: getComputedStyle(t).pointerEvents
  });
})()`);
const tm = JSON.parse(topMost);
console.log(g, 'maskOpen=', maskOpen, tm);

await shot('72-toast-over-modal');
console.log('');
console.log('居中偏差 dx/dy =', g.dx, g.dy, '（0 表示精确居中）');
console.log('toast 可穿透点击 =', tm.toastPE === 'none');
console.log('toast 层级高于弹窗遮罩 =', tm.toastZ > tm.maskZ, `(${tm.toastZ} > ${tm.maskZ})`);
console.log('文字居中 =', g.textAlign === 'center');

await browser.close();
