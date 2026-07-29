// Client-side thermal printing: WebUSB (USB printers) and Epson ePOS-Print
// (network printers reached by the browser on the salon LAN). Both fetch the
// server-rendered ESC/POS stream, so receipts look identical on every path.

// Epson ePOS-Print: POST the ESC/POS bytes (hex, wrapped in ePOS XML) to the
// printer's local endpoint. The browser sits on the same LAN as the printer,
// so this works with a remote server and NAT — nothing server→printer.
// Printer prerequisites: "Secure Printing" disabled; for an HTTPS app the
// printer's self-signed certificate must be accepted once per device
// (open https://<printer-ip> and confirm).
async function nimbusPrintEpos(escposUrl, printerAddr) {
  try {
    const res = await fetch(escposUrl, { credentials: 'same-origin' });
    if (!res.ok) throw new Error('HTTP ' + res.status);
    const bytes = new Uint8Array(await res.arrayBuffer());
    let hex = '';
    for (const b of bytes) hex += b.toString(16).padStart(2, '0');

    // Match the page scheme: http page → http printer (no mixed content),
    // https page → https printer (works after the cert is accepted).
    const base = printerAddr.includes('://')
      ? printerAddr
      : location.protocol + '//' + printerAddr;
    const xml =
      '<?xml version="1.0" encoding="utf-8"?>' +
      '<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body>' +
      '<epos-print xmlns="http://www.epson-pos.com/schemas/2011/03/epos-print">' +
      '<command>' + hex + '</command>' +
      '</epos-print></s:Body></s:Envelope>';

    const ctrl = new AbortController();
    const timer = setTimeout(() => ctrl.abort(), 20000);
    let printer;
    try {
      printer = await fetch(base + '/cgi-bin/epos/service.cgi?devid=local_printer&timeout=15000', {
        method: 'POST',
        headers: { 'Content-Type': 'text/xml; charset=utf-8' },
        body: xml,
        signal: ctrl.signal,
      });
    } catch (e) {
      throw new Error('pisač nije dostupan na ' + base
        + (location.protocol === 'https:' ? ' — otvorite tu adresu i prihvatite certifikat pisača' : ''));
    } finally {
      clearTimeout(timer);
    }
    const body = await printer.text();
    if (!printer.ok || !/success\s*=\s*"true"/.test(body)) {
      const code = (body.match(/code\s*=\s*"([^"]*)"/) || [])[1];
      throw new Error(code ? 'pisač javlja grešku ' + code : 'pisač je odbio ispis');
    }
    showToast('Poslano na pisač.');
  } catch (e) {
    showToast('Ispis nije uspio: ' + (e.message || e));
  }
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
