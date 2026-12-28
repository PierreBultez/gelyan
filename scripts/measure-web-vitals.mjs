#!/usr/bin/env node
/**
 * LCP and CLS of the demo shop on a mobile profile (docs/specs/demo-storefront.md §7, D13).
 *
 *   node scripts/measure-web-vitals.mjs [store origin] [runs]
 *
 * Profile of a mid-range phone, as Lighthouse applies « Slow 4G » through DevTools: 412 × 823 at
 * 1.75, CPU slowed 4 times, 562.5 ms of latency per request, 1,474.56 Kbit/s down, 675 Kbit/s up. Each run is a first visit (new profile, empty
 * cache) and scrolls to the end of the page, so late layout shifts count. The result is the median
 * and the worst of the runs. Exit code 1 when a median misses its target.
 */
import { chromium } from '@playwright/test';

const origin = process.argv[2] ?? 'http://127.0.0.1:4200';
const runs = Number(process.argv[3] ?? 3);
const PAGES = [['home', '/'], ['category', '/c/homme'], ['product', '/p/hoodie-kveld']];
const TARGET = { lcp: 2500, cls: 0.1 };

const browser = await chromium.launch({ channel: process.env['PLAYWRIGHT_CHANNEL'] ?? 'chrome' });

async function visit(path) {
  const context = await browser.newContext({
    viewport: { width: 412, height: 823 }, deviceScaleFactor: 1.75, isMobile: true, hasTouch: true, locale: 'fr-FR',
  });
  const page = await context.newPage();
  const cdp = await context.newCDPSession(page);
  await cdp.send('Network.enable');
  await cdp.send('Network.emulateNetworkConditions', {
    offline: false, latency: 562.5, downloadThroughput: (1474.56 * 1024) / 8, uploadThroughput: (675 * 1024) / 8,
  });
  await cdp.send('Emulation.setCPUThrottlingRate', { rate: 4 });
  let bytes = 0;
  cdp.on('Network.loadingFinished', (event) => (bytes += event.encodedDataLength));
  await page.addInitScript(() => {
    const seen = (window.__vitals = { lcp: 0, element: '', shifts: [] });
    new PerformanceObserver((list) => {
      for (const entry of list.getEntries()) {
        seen.lcp = entry.startTime;
        seen.element = `${entry.element?.tagName ?? '?'} ${(entry.url || '').split('/').at(-1)}`.trim();
      }
    }).observe({ type: 'largest-contentful-paint', buffered: true });
    new PerformanceObserver((list) => {
      for (const { hadRecentInput, startTime, value } of list.getEntries()) {
        if (!hadRecentInput) seen.shifts.push([startTime, value]);
      }
    }).observe({ type: 'layout-shift', buffered: true });
  });
  const response = await page.goto(origin + path, { waitUntil: 'load' });
  if (!response?.ok()) throw new Error(`${path}: HTTP ${response?.status()}`);
  await page.waitForTimeout(1000);
  const atLoad = bytes;
  // Read before scrolling: a photo further down is not what the visitor waits for.
  const { lcp, element } = await page.evaluate(() => window.__vitals);
  await page.evaluate(async () => {
    for (let y = 0; y < document.body.scrollHeight; y += 800) {
      window.scrollTo(0, y);
      await new Promise((resolve) => setTimeout(resolve, 60));
    }
  });
  await page.waitForTimeout(500);
  const { shifts } = await page.evaluate(() => window.__vitals);
  await context.close();
  if (!lcp) throw new Error(`${path}: no LCP entry`);
  return { lcp, element, cls: worstWindow(shifts), bytes: atLoad };
}

/** Definition of CLS: the largest group of shifts less than 1 s apart, 5 s long at most. */
function worstWindow(shifts) {
  let worst = 0, sum = 0, first = 0, previous = -Infinity;
  for (const [time, value] of shifts) {
    if (time - previous >= 1000 || time - first >= 5000) [sum, first] = [0, time];
    sum += value;
    previous = time;
    worst = Math.max(worst, sum);
  }
  return worst;
}

const median = (values) => values.toSorted((a, b) => a - b)[Math.floor(values.length / 2)];
let missed = false;
try {
  await visit('/'); // Warm-up: the first request of a server start is not what a visitor meets.
  for (const [name, path] of PAGES) {
    const results = [];
    for (let run = 0; run < runs; run += 1) results.push(await visit(path));
    const lcp = median(results.map((r) => r.lcp));
    const cls = median(results.map((r) => r.cls));
    missed ||= lcp > TARGET.lcp || cls > TARGET.cls;
    console.log(
      `${name.padEnd(9)} LCP ${Math.round(lcp)} ms (worst ${Math.round(Math.max(...results.map((r) => r.lcp)))})`
      + `  CLS ${cls.toFixed(3)} (worst ${Math.max(...results.map((r) => r.cls)).toFixed(3)})`
      + `  ${Math.round(median(results.map((r) => r.bytes)) / 1024)} KiB before scrolling  ${results[0].element}`,
    );
  }
} finally {
  await browser.close();
}
console.log(`browser ${browser.version()}, ${runs} runs per page, targets LCP ${TARGET.lcp} ms, CLS ${TARGET.cls}`);
process.exitCode = missed ? 1 : 0;
