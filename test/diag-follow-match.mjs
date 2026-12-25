/* 关键验证：印章跟手预览位置 == 真实落章位置
 *
 * 这是整个功能唯一真正重要的断言。预览若和落章不一致，
 * 功能反而比没有更糟 —— 用户看到 A，落下 B。
 *
 * 做法：鼠标停在某点 → 记印章跟手矩形 → 走真实 click 落章 →
 *       从引擎读 PlacedSeal 的 pt 坐标 → 换算成屏幕矩形 → 比对。
 */
import { launch, sleep, freshProfile } from './cdp.mjs';

const browser = await launch({ profileDir: freshProfile('ghostmatch'), port: 9425 });
const page = await browser.newPage();
page.on((m) => {
  if (m.method === 'Runtime.exceptionThrown') {
    console.log('[EXC]', m.params.exceptionDetails.exception?.description || m.params.exceptionDetails.text);
  }
});

await page.send('Page.navigate', { url: 'http://127.0.0.1:8123/index.html' });
await sleep(1800);
for (let i = 0; i < 40; i++) {
  if (await page.eval('!!window._wasmReady').catch(() => false)) break;
  await sleep(500);
}

const r = await page.eval(`(async () => {
  const p = window.OFD_Plugin;
  const buf = await (await fetch('test_labor_contract.pdf')).arrayBuffer();
  await p.LoadFile(new Uint8Array(buf), 'test_labor_contract.pdf');
  await p.SetPageMode(1, 100);
  await new Promise(r => setTimeout(r, 1500));

  document.getElementById('sealModal').classList.add('open');
  document.getElementById('sealModalOk').click();
  await new Promise(r => setTimeout(r, 800));

  const screen = document.getElementById('screen');
  const canvas = document.querySelector('#screen canvas[data-page="0"]');
  const cr = canvas.getBoundingClientRect();
  const pw = Number(await p.GetPageWidth(0)) || 595;
  const ph = Number(await p.GetPageHeight(0)) || 842;

  // 选三个有代表性的点：页中心、靠左下、靠右上
  const cases = [
    { name: '页中心',   fx: 0.50, fy: 0.50 },
    { name: '靠左下',   fx: 0.10, fy: 0.90 },
    { name: '靠右上',   fx: 0.90, fy: 0.10 }
  ];
  const out = [];

  for (const cs of cases) {
    const mx = cr.left + cr.width * cs.fx;
    const my = cr.top + cr.height * cs.fy;

    // 1. 预览
    screen.dispatchEvent(new MouseEvent('mousemove', { clientX: mx, clientY: my, bubbles: true }));
    await new Promise(r2 => requestAnimationFrame(() => requestAnimationFrame(r2)));
    const g = document.getElementById('sealFollow');
    const gr = g.getBoundingClientRect();
    const followBox = { l: gr.left, t: gr.top, w: gr.width, h: gr.height };

    // 2. 真实落章（真 click 派发到 #screen，走 Rust 监听 + window.SelectPoint）
    const before = (await p.GetSealInfoJson()).length;
    screen.dispatchEvent(new MouseEvent('click', {
      clientX: mx, clientY: my, button: 0, bubbles: true, cancelable: true }));
    await new Promise(r2 => setTimeout(r2, 1600));

    // 3. 从引擎读这一枚章的真实 pt 坐标
    const raw = await p.GetSealInfoJson();
    const arr = JSON.parse(raw || '[]');
    const last = arr[arr.length - 1];
    if (!last) { out.push({ name: cs.name, err: 'no seal, before=' + before }); continue; }

    // pt → 屏幕坐标
    const kx = cr.width / pw, ky = cr.height / ph;
    const real = {
      l: cr.left + last.x * kx,
      t: cr.top + last.y * ky,
      w: last.width * kx,
      h: last.height * ky
    };

    out.push({
      name: cs.name,
      follow: { l: +followBox.l.toFixed(1), t: +followBox.t.toFixed(1), w: +followBox.w.toFixed(1), h: +followBox.h.toFixed(1) },
      real:  { l: +real.l.toFixed(1),  t: +real.t.toFixed(1),  w: +real.w.toFixed(1),  h: +real.h.toFixed(1)  },
      dL: +(followBox.l - real.l).toFixed(2),
      dT: +(followBox.t - real.t).toFixed(2),
      dW: +(followBox.w - real.w).toFixed(2),
      dH: +(followBox.h - real.h).toFixed(2)
    });
  }

  return JSON.stringify(out, null, 2);
})()`);

console.log(r);
await browser.close();
