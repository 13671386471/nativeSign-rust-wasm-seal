// 精确测量 OFD 落章坐标偏差：按指定相对位置落章，读回 seal 数据，并从画布像素找红圈实际包围盒
import { readFileSync, writeFileSync, existsSync, mkdirSync } from 'node:fs';
import { createServer } from 'node:http';
import { extname, join, normalize } from 'node:path';
import { launch, sleep, waitFor, freshProfile } from './lib/cdp.mjs';

const ROOT = process.cwd();
const LOCAL = process.argv[2];
const FX = parseFloat(process.argv[3] || '0.50'); // 点击点相对 X
const FY = parseFloat(process.argv[4] || '0.735'); // 点击点相对 Y
const MIME = {
  '.html': 'text/html; charset=utf-8', '.js': 'text/javascript; charset=utf-8',
  '.mjs': 'text/javascript; charset=utf-8', '.wasm': 'application/wasm',
  '.otf': 'font/otf', '.ttf': 'font/ttf', '.pdf': 'application/pdf',
};
const server = createServer((req, res) => {
  try {
    let p = decodeURIComponent(req.url.split('?')[0]);
    if (p === '/') p = '/index.html';
    if (p === '/__t.bin' && LOCAL && existsSync(LOCAL)) {
      res.writeHead(200, { 'Content-Type': 'application/octet-stream', 'Cache-Control': 'no-store' });
      res.end(readFileSync(LOCAL));
      return;
    }
    const buf = readFileSync(normalize(join(ROOT, p)));
    res.writeHead(200, { 'Content-Type': MIME[extname(p).toLowerCase()] || 'application/octet-stream', 'Cache-Control': 'no-store' });
    res.end(buf);
  } catch { res.writeHead(404).end(); }
});
await new Promise((r) => server.listen(0, '127.0.0.1', r));
const port = server.address().port;

mkdirSync('out', { recursive: true });
const browser = await launch({ profileDir: freshProfile('sealpos') });
const page = await browser.newPage();
const logs = [];
page.on((m) => {
  if (m.method === 'Runtime.consoleAPICalled') {
    logs.push('[' + m.params.type + '] ' + (m.params.args || []).map(a => a.value !== undefined ? a.value : (a.description || a.type)).join(' '));
  }
});
await page.send('Page.navigate', { url: `http://127.0.0.1:${port}/index.html` });
await waitFor(async () => await page.eval('!!window.OFD_Plugin && !!window._wasmReady'), { label: '引擎就绪', timeout: 90000 });

const b64 = readFileSync(LOCAL).toString('base64');
const res = await page.eval(`(async () => {
  const bin = atob(${JSON.stringify(b64)});
  const data = new Uint8Array(bin.length);
  for (let i=0;i<bin.length;i++) data[i]=bin.charCodeAt(i);
  const p = window.OFD_Plugin;
  await p.SetPageMode(1, 100);
  await p.LoadFile(data, 'loan.ofd');

  // 走真实流程：先设置当前印章信息
  await p.SetCurrentSealInfo('电子印章', '', '测试', 'sm2');

  // 按相对位置换算成 50000 比例坐标落章
  const px = Math.round(${FX} * 50000);
  const py = Math.round(${FY} * 50000);
  const cPages = '0,' + px + ',5,5,' + py;
  const ret = await p.AddSeal(cPages, '', 'AUTO_ADD_SEAL_FROM_PATH');
  const json = await p.GetSealInfoJson();
  // 落章后强制重绘：切换 page_mode/zoom 触发 refresh_render，再切回 Original
  try { await p.SetPageMode(0, 100); } catch(e) {}
  try { await p.SetPageMode(1, 100); } catch(e) {}
  return JSON.stringify({ ret, px, py, seals: json });
})()`);
const r = JSON.parse(res);
console.log('AddSeal ret =', r.ret, ' 点击点(50000比例) =', r.px, r.py);
const seals = JSON.parse(r.seals || '[]');
let sealCx = 0, sealCy = 0, sealW = 0;
if (seals.length) {
  const s = seals[0];
  sealCx = s.x + s.width / 2;
  sealCy = s.y + s.height / 2;
  sealW = s.width;
  console.log('seal: x=%s y=%s w=%s h=%s  中心=(%s,%s)',
    s.x?.toFixed(2), s.y?.toFixed(2), s.width?.toFixed(2), s.height?.toFixed(2),
    sealCx.toFixed(1), sealCy.toFixed(1));
}
await sleep(1500);

// 只看印章预期区域（排除文档自带的"何永进"红字）：以 seal 中心为基准取窗口
const box = JSON.parse(await page.eval(`(() => {
  const c = document.querySelector('canvas[data-page="0"]');
  if (!c) return JSON.stringify({err:'no canvas'});
  const ctx = c.getContext('2d');
  const d = ctx.getImageData(0,0,c.width,c.height).data;
  const cx = ${JSON.stringify(sealCx)};
  const cy = ${JSON.stringify(sealCy)};
  const R = 80;
  let minX=1e9,minY=1e9,maxX=-1,maxY=-1,n=0;
  const x0s=Math.max(0,Math.floor(cx-R)), x1s=Math.min(c.width-1,Math.ceil(cx+R));
  const y0s=Math.max(0,Math.floor(cy-R)), y1s=Math.min(c.height-1,Math.ceil(cy+R));
  for (let y=y0s;y<=y1s;y++) for (let x=x0s;x<=x1s;x++){
    const i=(y*c.width+x)*4;
    const Rc=d[i],G=d[i+1],B=d[i+2],A=d[i+3];
    if (A>100 && Rc>150 && Rc-G>50 && Rc-B>50){ n++;
      if(x<minX)minX=x; if(x>maxX)maxX=x; if(y<minY)minY=y; if(y>maxY)maxY=y; }
  }
  return JSON.stringify({canvas:[c.width,c.height], search:[x0s,y0s,x1s,y1s], redPixels:n, box: n? [minX,minY,maxX,maxY] : null});
})()`));
console.log('画布尺寸:', box.canvas, ' 搜索区:', box.search, ' 偏红像素数:', box.redPixels);
if (box.box) {
  const [x0, y0, x1, y1] = box.box;
  const w = x1 - x0 + 1, h = y1 - y0 + 1;
  console.log('红圈包围盒: x=' + x0 + '..' + x1 + ' y=' + y0 + '..' + y1 + '  尺寸=' + w + 'x' + h);
  console.log('其中心 = (' + ((x0+x1)/2).toFixed(1) + ', ' + ((y0+y1)/2).toFixed(1) + ')');
  const expX = FX * box.canvas[0], expY = FY * box.canvas[1];
  console.log('期望中心(点击点) = (' + expX.toFixed(1) + ', ' + expY.toFixed(1) + ')');
  console.log('偏差 = (' + ((x0+x1)/2 - expX).toFixed(1) + ', ' + ((y0+y1)/2 - expY).toFixed(1) + ')');
  console.log('期望尺寸 = 120x120，实际 = ' + w + 'x' + h);
  const dx = (x0+x1)/2 - expX, dy = (y0+y1)/2 - expY;
  const ok = Math.abs(dx) <= 2 && Math.abs(dy) <= 2 && Math.abs(w - 120) <= 3;
  console.log('\n判定: ' + (ok ? '✅ 通过（位置与尺寸均符合预期）' : '❌ 失败（位置或尺寸偏差过大）'));
  // 在页面上画一个醒目标记框（绿色），圈出红圈实际包围盒，便于截图核对
  await page.eval(`(() => {
    const c = document.querySelector('canvas[data-page="0"]');
    const r = c.getBoundingClientRect();
    const kx = r.width / c.width, ky = r.height / c.height;
    const div = document.createElement('div');
    div.style.cssText = 'position:fixed;border:2px solid #00C000;z-index:99999;pointer-events:none;'
      + 'left:' + (r.left + ${x0} * kx) + 'px;'
      + 'top:' + (r.top + ${y0} * ky) + 'px;'
      + 'width:' + (${w} * kx) + 'px;height:' + (${h} * ky) + 'px;';
    document.body.appendChild(div);
    c.scrollIntoView({block:'center'});
  })()`);
  await sleep(600);
}
const shot = await page.send('Page.captureScreenshot', { format: 'png' });
writeFileSync('out/ofd-seal-pos.png', Buffer.from(shot.data, 'base64'));
console.log('截图: out/ofd-seal-pos.png');
browser.close();
server.close();
