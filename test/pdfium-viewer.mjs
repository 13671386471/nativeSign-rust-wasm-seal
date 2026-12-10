// 用 Chrome 内置 PDF 阅读器（内核 = PDFium）渲染原文件，判断「文档本身是否可渲染」
import { writeFileSync, mkdirSync } from 'node:fs';
import { launch, sleep, freshProfile } from './lib/cdp.mjs';

const PDF = process.argv[2];
mkdirSync('out', { recursive: true });
const browser = await launch({ profileDir: freshProfile('pdfview') });
const page = await browser.newPage();
await page.send('Page.navigate', { url: 'file:///' + PDF.replace(/\\/g, '/') });
await sleep(4000);
const png = await page.send('Page.captureScreenshot', { format: 'png' });
writeFileSync('out/pdfium-viewer.png', Buffer.from(png.data, 'base64'));
console.log('已写出 out/pdfium-viewer.png');
browser.close();
