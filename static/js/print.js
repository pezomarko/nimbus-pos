// Client-side thermal printing: WebUSB (USB printers) and Epson ePOS-Print
// (network printers reached by the browser on the salon LAN). Both fetch the
// server-rendered ESC/POS stream, so receipts look identical on every path.

// Epson ePOS-Print: POST the ESC/POS bytes (hex, wrapped in ePOS XML) to the
// printer's local endpoint. The browser sits on the same LAN as the printer,
// so this works with a remote server and NAT — nothing server→printer.
// Printer prerequisites: "Secure Printing" disabled; for an HTTPS app the
// printer's certificate must be trusted by THIS browser. With the factory
// self-signed certificate Chrome/Samsung remember the "proceed" exception for
// 7 days per browser profile — the Pisač page offers a CA-signed bundle that
// makes it permanent. Every attempt and every probe is reported to
// POST /printer/log so failures can be read on the server (Pisač → Dnevnik).

// "Chrome (aplikacija)" / "Samsung Internet (kartica)": which engine and
// whether the installed PWA is running — cert exceptions are per profile.
function nimbusBrowserLabel() {
  const ua = navigator.userAgent;
  let name = 'preglednik';
  if (/SamsungBrowser/.test(ua)) name = 'Samsung Internet';
  else if (/EdgA?\//.test(ua)) name = 'Edge';
  else if (/Firefox|FxiOS/.test(ua)) name = 'Firefox';
  else if (/Chrome\/|CriOS/.test(ua)) name = 'Chrome';
  else if (/Safari/.test(ua)) name = 'Safari';
  return name + (nimbusIsStandalone() ? ' (aplikacija)' : ' (kartica)');
}

function nimbusIsStandalone() {
  try {
    return (window.matchMedia && window.matchMedia('(display-mode: standalone)').matches) || navigator.standalone === true;
  } catch (e) { return false; }
}

// Chrome ≥ 142 gates public-site → LAN requests behind a "Local network access"
// permission (prompt on first use; "Block" or a dismissed prompt = every ePOS
// fetch fails instantly with "Failed to fetch", indistinguishable from a
// certificate refusal). The state is queried once per load and before each
// attempt and reported with every log row so it can be read on the server.
let nimbusLnaState = 'unknown';
async function nimbusRefreshLna() {
  try {
    if (!navigator.permissions || !navigator.permissions.query) { nimbusLnaState = 'unsupported'; return nimbusLnaState; }
    const st = await navigator.permissions.query({ name: 'local-network-access' });
    nimbusLnaState = st.state || 'unknown';
    if (st && !st.__nimbus) { st.__nimbus = true; st.onchange = () => { nimbusLnaState = st.state; }; }
  } catch (e) { nimbusLnaState = 'unsupported'; }
  return nimbusLnaState;
}
nimbusRefreshLna();

function nimbusClientInfo() {
  return {
    ua: navigator.userAgent,
    lna: nimbusLnaState,
    standalone: nimbusIsStandalone(),
    online: navigator.onLine,
    page: location.pathname,
    host: location.host,                      // pos2.… = own tab/PWA, kasa.… = framed in the booking app
    framed: (() => { try { return window.top !== window; } catch (e) { return true; } })(),
    sw: !!(navigator.serviceWorker && navigator.serviceWorker.controller),
    lang: navigator.language,
  };
}

// Match the page scheme: http page → http printer (no mixed content),
// https page → https printer (works once the certificate is trusted).
function nimbusEposBase(printerAddr) {
  return printerAddr.includes('://') ? printerAddr : location.protocol + '//' + printerAddr;
}

// Fire-and-forget report to the server; never blocks or throws.
function nimbusPrintReport(r) {
  try {
    const body = Object.assign({ browser: nimbusBrowserLabel(), client: nimbusClientInfo() }, r);
    fetch('/printer/log', {
      method: 'POST',
      credentials: 'same-origin',
      keepalive: true,
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(body),
    }).catch(() => {});
  } catch (e) { /* ignore */ }
}

// A fetch() to the printer that threw: the browser gives no reason, only
// timing does. A TLS refusal (untrusted certificate) fails within a few
// hundred ms; a printer that is off / on another network takes seconds
// (ARP / connect timeout) or hits our own AbortController.
function nimbusEposStage(e, ms) {
  if (e && e.name === 'AbortError') return 'timeout';
  if (nimbusLnaState === 'denied') return 'lna';
  return ms < 2500 ? 'tls' : 'unreachable';
}

const NIMBUS_LNA_HELP = 'Chrome je blokirao pristup lokalnoj mreži (dozvola „Lokalna mreža” za ' + location.host + ' je odbijena). Chrome ⋮ → Postavke → Postavke web-lokacija → Lokalna mreža → ' + location.host + ' → Dopusti, zatim osvježite stranicu. Ako se pojavi upit „…želi pristupiti uređajima na lokalnoj mreži”, odaberite Dopusti.';

function nimbusEposExplain(stage, base, ms) {
  const who = nimbusBrowserLabel();
  if (stage === 'lna') return NIMBUS_LNA_HELP;
  if (stage === 'tls') {
    if (/Chrome/.test(who) && nimbusLnaState === 'prompt') return who + ' je odbio vezu s ' + base + ' (' + ms + ' ms) — Chrome traži dozvolu „Lokalna mreža” za ' + location.host + ': ako je upit odbačen, ' + NIMBUS_LNA_HELP;
    return who + ' je odbio vezu s ' + base + ' (' + ms + ' ms) — najvjerojatnije certifikat pisača nije prihvaćen u ovom pregledniku (pamti se 7 dana). Otvorite Pisač → „Provjeri certifikat".';
  }
  if (stage === 'timeout') return 'pisač na ' + base + ' nije odgovorio u 20 s — je li upaljen i na istoj mreži?';
  if (stage === 'unreachable') return 'pisač na ' + base + ' je nedostupan (' + ms + ' ms) — provjerite napajanje, kabel i IP adresu.';
  return 'pisač nije dostupan na ' + base;
}

let nimbusLastPrintError = null;
async function nimbusPrintEpos(escposUrl, printerAddr) {
  const base = nimbusEposBase(printerAddr);
  const t0 = performance.now();
  const ms = () => Math.round(performance.now() - t0);
  const fail = (stage, error, msg, toastMs) => {
    nimbusLastPrintError = { stage, error };
    nimbusPrintReport({ kind: 'print', target: escposUrl, printer: base, ok: false, stage, error, ms: ms() });
    showToast('Ispis nije uspio: ' + msg, toastMs || 8000);
    if (stage === 'tls' || stage === 'lna') nimbusPrinterBanner(true, base, stage);
  };
  let bytes;
  try {
    const res = await fetch(escposUrl, { credentials: 'same-origin' });
    if (!res.ok) throw new Error('HTTP ' + res.status);
    bytes = new Uint8Array(await res.arrayBuffer());
  } catch (e) {
    fail('server', String(e && e.message || e), 'račun nije dohvaćen s poslužitelja (' + (e && e.message || e) + ')');
    return false;
  }
  let hex = '';
  for (const b of bytes) hex += b.toString(16).padStart(2, '0');
  const xml =
    '<?xml version="1.0" encoding="utf-8"?>' +
    '<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body>' +
    '<epos-print xmlns="http://www.epson-pos.com/schemas/2011/03/epos-print">' +
    '<command>' + hex + '</command>' +
    '</epos-print></s:Body></s:Envelope>';

  const ctrl = new AbortController();
  const timer = setTimeout(() => ctrl.abort(), 20000);
  await nimbusRefreshLna();
  const t1 = performance.now();
  let printer;
  try {
    printer = await fetch(base + '/cgi-bin/epos/service.cgi?devid=local_printer&timeout=15000', {
      method: 'POST',
      headers: { 'Content-Type': 'text/xml; charset=utf-8' },
      body: xml,
      signal: ctrl.signal,
    });
  } catch (e) {
    const took = Math.round(performance.now() - t1);
    const stage = nimbusEposStage(e, took);
    fail(stage, (e && e.name ? e.name + ': ' : '') + (e && e.message || e), nimbusEposExplain(stage, base, took), 12000);
    return false;
  } finally {
    clearTimeout(timer);
  }
  let body = '';
  try { body = await printer.text(); } catch (e) { body = ''; }
  if (!printer.ok || !/success\s*=\s*"true"/.test(body)) {
    const code = (body.match(/code\s*=\s*"([^"]*)"/) || [])[1];
    const status = (body.match(/status\s*=\s*"([^"]*)"/) || [])[1];
    const err = 'HTTP ' + printer.status + (code ? ' code=' + code : '') + (status ? ' status=' + status : '');
    fail(printer.ok ? 'printer' : 'response', err, code ? 'pisač javlja grešku ' + code + ' (' + nimbusEposCode(code) + ')' : 'pisač je odbio ispis (HTTP ' + printer.status + ')');
    return false;
  }
  nimbusPrintReport({ kind: 'print', target: escposUrl, printer: base, ok: true, stage: 'ok', ms: ms() });
  nimbusPrinterBanner(false);
  showToast('Poslano na pisač.');
  return true;
}

// ePOS-Print error codes (Epson ePOS-Print XML spec) in plain words.
function nimbusEposCode(code) {
  return ({
    EPTR_AUTOMATICAL: 'automatski oporavljiva greška',
    EPTR_COVER_OPEN: 'otvoren poklopac',
    EPTR_CUTTER: 'greška rezača',
    EPTR_MECHANICAL: 'mehanička greška',
    EPTR_REC_EMPTY: 'nema papira',
    EPTR_UNRECOVERABLE: 'neoporavljiva greška',
    SchemaError: 'neispravan zahtjev',
    DeviceNotFound: 'ID uređaja nije local_printer',
    PrintSystemError: 'greška sustava za ispis',
    EX_BADPORT: 'greška porta',
    EX_TIMEOUT: 'istek vremena u pisaču',
    EX_SPOOLER: 'red za ispis pun',
    TooManyRequests: 'previše zahtjeva',
    RequestEntityTooLarge: 'prevelik zahtjev',
  })[code] || 'nepoznato';
}

// GET the ePOS endpoint from this browser without printing: an opaque
// response means TLS is fine (certificate trusted here); a throw is a
// refusal or an unreachable printer. Logged like a print.
async function nimbusEposProbe(printerAddr, why) {
  const base = nimbusEposBase(printerAddr);
  const ctrl = new AbortController();
  const timer = setTimeout(() => ctrl.abort(), 8000);
  const t0 = performance.now();
  let ok = false, stage = 'ok', error = '';
  await nimbusRefreshLna();
  try {
    const res = await fetch(base + '/cgi-bin/epos/service.cgi?devid=local_printer', { mode: 'no-cors', cache: 'no-store', signal: ctrl.signal });
    // A real answer from the printer is an opaque response; anything else
    // came from a (stale) service worker's offline fallback = the fetch failed.
    if (res.type !== 'opaque') throw new TypeError('service worker fallback (' + res.type + ')');
    ok = true;
  } catch (e) {
    stage = nimbusEposStage(e, performance.now() - t0);
    error = (e && e.name ? e.name + ': ' : '') + (e && e.message || e);
  } finally {
    clearTimeout(timer);
  }
  const ms = Math.round(performance.now() - t0);
  nimbusPrintReport({ kind: 'probe', target: why, printer: base, ok, stage, error, ms });
  try { localStorage.setItem('nimbus-epos-probe', JSON.stringify({ at: Date.now(), ok, base, stage })); } catch (e) { /* ignore */ }
  return { ok, stage, ms, error, base };
}

// Pisač page button.
async function nimbusEposCheck(printerAddr, btn) {
  const out = document.getElementById('epos-cert-status');
  if (btn) btn.disabled = true;
  if (out) out.textContent = 'Provjeravam…';
  const r = await nimbusEposProbe(printerAddr, 'pisac');
  if (btn) btn.disabled = false;
  const who = nimbusBrowserLabel();
  let msg;
  if (r.ok) {
    msg = '✅ ' + who + ' dolazi do pisača na ' + r.base + ' (' + r.ms + ' ms) — certifikat je prihvaćen ovdje, ispis iz ove aplikacije radi.';
    nimbusPrinterBanner(false);
  } else if (r.stage === 'lna') {
    msg = '❌ ' + NIMBUS_LNA_HELP;
  } else if (r.stage === 'tls' && /Chrome/.test(who) && nimbusLnaState !== 'granted' && nimbusLnaState !== 'unsupported') {
    msg = '❌ ' + who + ' je odbio vezu s ' + r.base + ' nakon ' + r.ms + ' ms, a dozvola „Lokalna mreža” nije odobrena (' + nimbusLnaState + '). ' + NIMBUS_LNA_HELP;
  } else if (r.stage === 'tls') {
    msg = '❌ ' + who + ' je odbio vezu s ' + r.base + ' nakon ' + r.ms + ' ms. To je gotovo sigurno certifikat: ili ga ovaj preglednik nema prihvaćenog (iznimka traje 7 dana), ili je prihvaćen u drugom pregledniku. Gumb „Otvori pisač i prihvati" rješava odmah (do 7 dana); koraci dolje trajno.';
  } else if (r.stage === 'timeout') {
    msg = '❌ Pisač na ' + r.base + ' se nije javio u 8 s — je li upaljen i na istoj WiFi/LAN mreži kao tablet?';
  } else {
    msg = '❌ Pisač na ' + r.base + ' je nedostupan (' + r.ms + ' ms, ' + r.error + ') — napajanje, kabel, IP adresa (samotest pisača ispisuje IP).';
  }
  if (out) out.textContent = msg;
  showToast(r.ok ? 'Certifikat u redu.' : 'Pisač nedostupan iz ovog preglednika.', 5000);
  // Refresh the panel so the log table shows this probe — the swap replaces
  // the status element, so write the verdict again afterwards.
  const panel = document.querySelector('#printer-panel button[hx-get^="/printer/panel"]');
  if (panel && window.htmx) {
    document.body.addEventListener('htmx:afterSettle', () => {
      const again = document.getElementById('epos-cert-status');
      if (again) again.textContent = msg;
    }, { once: true });
    setTimeout(() => htmx.trigger(panel, 'click'), 300);
  }
}

// Sticky warning under the top of every page until a probe or print succeeds.
function nimbusPrinterBanner(show, base, stage) {
  const b = document.getElementById('printer-banner');
  try {
    if (show) sessionStorage.setItem('nimbus-printer-banner', JSON.stringify({ base, stage }));
    else sessionStorage.removeItem('nimbus-printer-banner');
  } catch (e) { /* ignore */ }
  if (!b) return;
  if (!show) { b.hidden = true; b.replaceChildren(); return; }
  const strong = document.createElement('strong');
  strong.textContent = 'Pisač: ' + nimbusBrowserLabel() + ' ne dolazi do ' + base + ' — računi se neće ispisati.' + (stage === 'lna' ? ' ' + NIMBUS_LNA_HELP : '');
  const a = document.createElement('a');
  a.href = base + '/cgi-bin/epos/service.cgi?devid=local_printer';
  a.target = '_blank'; a.rel = 'noopener'; a.setAttribute('hx-boost', 'false');
  a.textContent = 'Otvori pisač i prihvati certifikat';
  const p = document.createElement('a');
  p.href = '/printer'; p.textContent = 'Pisač → upute';
  const again = document.createElement('button');
  again.type = 'button'; again.textContent = 'Provjeri ponovno';
  again.onclick = async () => {
    again.disabled = true;
    const r = await nimbusEposProbe(base, 'banner');
    again.disabled = false;
    if (r.ok) { nimbusPrinterBanner(false); showToast('Pisač je opet dostupan.'); }
    else showToast('I dalje nedostupan (' + r.stage + ', ' + r.ms + ' ms).', 5000);
  };
  b.replaceChildren(strong, a, p, again);
  b.hidden = false;
}

// Re-show a pending banner after boosted navigations (the body is swapped).
function nimbusPrinterBannerRestore() {
  let saved = null;
  try { saved = JSON.parse(sessionStorage.getItem('nimbus-printer-banner') || 'null'); } catch (e) { saved = null; }
  if (saved && saved.base) nimbusPrinterBanner(true, saved.base, saved.stage);
}
document.addEventListener('DOMContentLoaded', nimbusPrinterBannerRestore);
document.addEventListener('htmx:afterSettle', (e) => {
  if (e.detail && e.detail.target === document.body) nimbusPrinterBannerRestore();
});

// Kasa page (pages/pos.html): probe at most every 30 min per browser, and
// whenever a banner is already up. Catches the expired 7-day exception at
// the start of the day instead of at the first customer.
function nimbusEposAutoProbe() {
  const el = document.getElementById('pos-layout');
  const addr = el && el.dataset.eposAddr;
  if (!addr) return;
  let last = null;
  try { last = JSON.parse(localStorage.getItem('nimbus-epos-probe') || 'null'); } catch (e) { last = null; }
  const fresh = last && last.ok && Date.now() - last.at < 30 * 60 * 1000;
  if (fresh) return;
  nimbusEposProbe(addr, 'kasa').then((r) => {
    if (r.ok) nimbusPrinterBanner(false);
    else nimbusPrinterBanner(true, r.base, r.stage);
  });
}

async function nimbusUsbDevice() {
  const paired = await navigator.usb.getDevices();
  if (paired.length) return paired[0];
  // USB class 7 = printer; fall back to an unfiltered chooser for printers
  // that expose a vendor-specific class instead.
  try {
    return await navigator.usb.requestDevice({ filters: [{ classCode: 7 }] });
  } catch (e) {
    return await navigator.usb.requestDevice({ filters: [] });
  }
}

async function nimbusPrintUsb(escposUrl) {
  if (!('usb' in navigator)) {
    showToast('WebUSB nije podržan u ovom pregledniku — koristite Chrome ili Edge.');
    return;
  }
  try {
    const res = await fetch(escposUrl, { credentials: 'same-origin' });
    if (!res.ok) throw new Error('HTTP ' + res.status);
    const bytes = new Uint8Array(await res.arrayBuffer());

    const dev = await nimbusUsbDevice();
    await dev.open();
    if (dev.configuration === null) await dev.selectConfiguration(1);

    // Prefer the printer-class interface, else the first one with an OUT endpoint.
    let ifaceNum = null, epNum = null;
    for (const iface of dev.configuration.interfaces) {
      for (const alt of iface.alternates) {
        const out = alt.endpoints.find((e) => e.direction === 'out');
        if (out && (alt.interfaceClass === 7 || ifaceNum === null)) {
          ifaceNum = iface.interfaceNumber;
          epNum = out.endpointNumber;
          if (alt.interfaceClass === 7) break;
        }
      }
    }
    if (ifaceNum === null) throw new Error('Pisač nema izlazni USB kanal');
    await dev.claimInterface(ifaceNum);

    const CHUNK = 16384;
    for (let i = 0; i < bytes.length; i += CHUNK) {
      await dev.transferOut(epNum, bytes.slice(i, i + CHUNK));
    }
    await dev.releaseInterface(ifaceNum).catch(() => {});
    await dev.close().catch(() => {});
    showToast('Poslano na pisač.');
  } catch (e) {
    if (e && e.name === 'NotFoundError') return; // user closed the device picker
    showToast('Ispis nije uspio: ' + (e.message || e));
  }
}

// ---- Print queue: remote slips pulled by the salon tablet -------------------
// The server queues a slip per office (web shop pickup orders); the printer
// cannot poll it (Epson TM-T20IV has no Server Direct Print), so the signed-in
// tablet does: every minute, on every screen wake / tab return and right after
// load. ePOS registers print automatically (claim → print → ack); every other
// mode, a job past its automatic attempts, or one older than two days is shown
// in the #wo-banner with Otvori / Ispiši / Gotovo.
const NIMBUS_QUEUE_EVERY_MS = 60 * 1000;
let nimbusQueueJobs = [];
let nimbusQueueBusy = false;
let nimbusQueueTimer = null;
let nimbusQueueLastAt = 0;

function nimbusQueueEnabled() {
  // Only the signed-in shell, never the login/offline pages. Checked by the
  // shell wrapper, not the sidebar: framed by the booking app (kasa.html) the
  // shell renders without a sidebar and those tablets must still print queued
  // slips (27.10.2026 — Ilica never polled the queue inside the frame).
  return !!document.querySelector('.shell');
}

async function nimbusQueuePost(url, body) {
  try {
    const r = await fetch(url, { method: 'POST', credentials: 'same-origin', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body || {}) });
    return r.ok;
  } catch (e) { return false; }
}

async function nimbusQueuePoll(why) {
  if (!nimbusQueueEnabled() || document.hidden || nimbusQueueBusy) return;
  if (why === 'wake' && Date.now() - nimbusQueueLastAt < 5000) return;
  nimbusQueueBusy = true;
  nimbusQueueLastAt = Date.now();
  let data = null;
  try {
    const r = await fetch('/printer/queue', { credentials: 'same-origin', cache: 'no-store' });
    if (r.status === 401 || r.status === 403) { nimbusQueueStop(); return; }
    if (!r.ok) return;
    data = await r.json();
  } catch (e) { return; } finally { nimbusQueueBusy = false; }
  if (!data || !Array.isArray(data.jobs)) return;
  for (const label of (data.printed || [])) showToast('🛍️ ' + label + ' — listić ispisan.', 6000);
  const manual = [];
  for (const j of data.jobs) {
    if (j.auto && data.mode === 'epos' && data.eposAddr) {
      nimbusQueueBusy = true;
      try {
        const claimed = await nimbusQueuePost('/printer/queue/' + j.id + '/claim');
        if (!claimed) continue;
        nimbusLastPrintError = null;
        const ok = await nimbusPrintEpos(j.escpos, data.eposAddr);
        const err = nimbusLastPrintError || {};
        await nimbusQueuePost('/printer/queue/' + j.id + '/ack', { ok: !!ok, stage: err.stage || '', error: err.error || '' });
        if (ok) showToast('🛍️ ' + j.label + ' — listić ispisan.', 6000);
        else manual.push(j);
      } finally { nimbusQueueBusy = false; }
    } else {
      manual.push(j);
    }
  }
  nimbusQueueJobs = manual.map((j) => Object.assign({ mode: data.mode, eposAddr: data.eposAddr }, j));
  nimbusQueueBanner();
}

function nimbusQueueStop() {
  if (nimbusQueueTimer) { clearInterval(nimbusQueueTimer); nimbusQueueTimer = null; }
}

function nimbusQueueStart() {
  if (!nimbusQueueEnabled()) return;
  if (!nimbusQueueTimer) nimbusQueueTimer = setInterval(() => nimbusQueuePoll('timer'), NIMBUS_QUEUE_EVERY_MS);
  nimbusQueuePoll('start');
}

// Sticky list of slips that need a hand: link to the order, print per mode, close.
function nimbusQueueBanner() {
  const b = document.getElementById('wo-banner');
  if (!b) return;
  if (!nimbusQueueJobs.length) { b.hidden = true; b.replaceChildren(); return; }
  b.replaceChildren();
  for (const j of nimbusQueueJobs) {
    const row = document.createElement('div');
    row.className = 'wo-job';
    const strong = document.createElement('strong');
    strong.textContent = '🛍️ ' + j.label + (j.kind === 'web_order_cancel' ? ' (OTKAZANO)' : '');
    row.appendChild(strong);
    if (j.error && j.attempts >= 5) {
      const e = document.createElement('span');
      e.className = 'wo-err';
      e.textContent = 'automatski ispis nije uspio (' + j.error + ')';
      row.appendChild(e);
    }
    const open = document.createElement('a');
    open.href = j.open; open.textContent = j.kind === 'invoice' ? 'Otvori račun' : 'Otvori narudžbu';
    row.appendChild(open);
    const closeJob = async (how, msg) => {
      await nimbusQueuePost('/printer/queue/' + j.id + '/done', { how });
      nimbusQueueJobs = nimbusQueueJobs.filter((x) => x.id !== j.id);
      nimbusQueueBanner();
      if (msg) showToast(msg);
    };
    if (j.mode === 'epos' && j.eposAddr) {
      const p = document.createElement('button');
      p.type = 'button'; p.textContent = 'Ispiši listić';
      p.onclick = async () => {
        p.disabled = true;
        nimbusLastPrintError = null;
        const ok = await nimbusPrintEpos(j.escpos, j.eposAddr);
        const err = nimbusLastPrintError || {};
        if (ok) { await nimbusQueuePost('/printer/queue/' + j.id + '/ack', { ok: true }); nimbusQueueJobs = nimbusQueueJobs.filter((x) => x.id !== j.id); nimbusQueueBanner(); }
        else { await nimbusQueuePost('/printer/queue/' + j.id + '/ack', { ok: false, stage: err.stage || '', error: err.error || '' }); p.disabled = false; }
      };
      row.appendChild(p);
    } else if (j.mode === 'escpos_service' && j.service) {
      const a = document.createElement('a');
      a.href = j.service; a.textContent = 'Ispiši listić (Bluetooth)'; a.setAttribute('hx-boost', 'false');
      a.onclick = () => { setTimeout(() => closeJob('manual', 'Listić poslan aplikaciji za ispis.'), 1500); };
      row.appendChild(a);
    } else {
      const a = document.createElement('a');
      a.href = j.slip + (j.slip.includes('?') ? '&' : '?') + 'print=1'; a.target = '_blank'; a.rel = 'noopener'; a.setAttribute('hx-boost', 'false');
      a.textContent = 'Ispiši listić';
      a.onclick = () => { setTimeout(() => closeJob('manual'), 1500); };
      row.appendChild(a);
    }
    const done = document.createElement('button');
    done.type = 'button'; done.className = 'wo-done'; done.textContent = 'Gotovo';
    done.title = 'Makni s popisa (narudžba ostaje u Web narudžbama)';
    done.onclick = () => closeJob('dismissed');
    row.appendChild(done);
    b.appendChild(row);
  }
  b.hidden = false;
}

document.addEventListener('DOMContentLoaded', nimbusQueueStart);
document.addEventListener('visibilitychange', () => { if (!document.hidden) nimbusQueuePoll('wake'); });
window.addEventListener('pageshow', () => nimbusQueuePoll('wake'));
window.addEventListener('focus', () => nimbusQueuePoll('wake'));
// hx-boost swaps the body: put the banner back from memory.
document.addEventListener('htmx:afterSettle', (e) => {
  if (e.detail && e.detail.target === document.body) { nimbusQueueBanner(); nimbusQueueStart(); }
});
