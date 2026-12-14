/* 验证签章列表：展开面板 / 点击跳转 / 页内角标 */
import { launch, freshProfile, attachCollector, sleep } from './cdp.mjs';
import { writeFileSync } from 'node:fs';

const FILE = 'file:///D:/workspace/self/rust-wasm-seal/index.redesign.html';
const OUT = 'D:/workspace/self/rust-wasm-seal/.tmp';

const shot = async (cdp, name) => {
  const r = await cdp.send('Page.captureScreenshot', { format: 'png' });
  writeFileSync(`${OUT}/${name}.png`, Buffer.from(r.data, 'base64'));
  console.log('  ✓ ' + name + '.png');
};

const b = await launch({ width: 1440, height: 900, profileDir: freshProfile('seal') });
const cdp = await b.newPage();
const log = attachCollector(cdp);

await cdp.send('Page.navigate', { url: FILE });
await sleep(1200);

const pages = await cdp.eval('document.querySelectorAll(".page").length');
const items = await cdp.eval('document.querySelectorAll(".seal-item").length');
console.log(`页面数=${pages}  签章条目=${items}`);

// 1. 打开签章列表
await cdp.send('Runtime.evaluate', { expression: 'openSealPop(document.getElementById("btnSealList"))' });
await sleep(600);
await shot(cdp, 'v1-pop');

// 2. 点击第 2 条（P18）→ 应跳转
await cdp.send('Runtime.evaluate', { expression: 'gotoSeal("S2")' });
await sleep(1600);
const cur = await cdp.eval('document.getElementById("curPage").textContent');
const scrollTop = await cdp.eval('document.getElementById("viewer").scrollTop');
console.log(`跳转后当前页=${cur}  scrollTop=${Math.round(scrollTop)}`);
await shot(cdp, 'v2-jump18');

// 3. 跳到 P47
await cdp.send('Runtime.evaluate', { expression: 'gotoSeal("S3")' });
await sleep(1600);
await shot(cdp, 'v3-jump47');

// 4. 页内角标打开面板
await cdp.eval('document.getElementById("viewer").scrollTo(0,0)');
await sleep(500);
await cdp.send('Runtime.evaluate', { expression: 'openSealPopFor(1)' });
await sleep(600);
await shot(cdp, 'v4-flag');

console.log('错误：', log.errors.length ? log.errors : '无');
b.close();
process.exit(0);
