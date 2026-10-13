// Nimbus POS client glue: service worker, toasts, offline banner, error
// surfacing, cart backup, cash tender helpers.
if ('serviceWorker' in navigator) {
  navigator.serviceWorker.register('/sw.js');
}

function showToast(msg, ms) {
  const box = document.getElementById('toast');
  if (!box) return;
  const el = document.createElement('div');
  el.className = 't';
  el.textContent = msg;
  box.appendChild(el);
  setTimeout(() => el.remove(), ms || 3500);
}

document.addEventListener('toast', (e) => showToast(e.detail.value || e.detail));

// Validation errors (422): swap inline where a dedicated error slot exists
// (operator switch); everywhere else surface a toast.
document.addEventListener('htmx:beforeSwap', (e) => {
  if (e.detail.xhr.status === 422 && e.detail.target && e.detail.target.id === 'switch-error') {
    e.detail.shouldSwap = true;
    e.detail.isError = false;
  }
});

document.addEventListener('htmx:responseError', (e) => {
  const xhr = e.detail.xhr;
  if (xhr.status === 422 && xhr.responseText) {
    if (e.detail.target && e.detail.target.id === 'switch-error') return; // swapped inline
    showToast(xhr.responseText.replace(/<[^>]+>/g, '').trim());
  } else {
    showToast('Greška na poslužitelju (' + xhr.status + ')');
  }
});

document.addEventListener('htmx:sendError', () => {
  showToast('Nema veze s poslužiteljem');
  setOffline(true);
});

// ---- persistent offline banner -------------------------------------------
function setOffline(off) {
  const b = document.getElementById('offline-banner');
  if (b) b.hidden = !off;
}
window.addEventListener('offline', () => setOffline(true));
window.addEventListener('online', () => { setOffline(false); showToast('Ponovno online'); });
setOffline(!navigator.onLine);

// ---- POS cart backup: a reload/crash must not lose the sale in progress ---
const CART_KEY = 'nimbus_cart';
document.addEventListener('htmx:afterSwap', (e) => {
  if (!e.detail.target || e.detail.target.id !== 'cart-panel') return;
  const cart = e.detail.target.querySelector('input[name="cart"]');
  if (cart) {
    if (cart.value && cart.value !== '[]') localStorage.setItem(CART_KEY, cart.value);
    else localStorage.removeItem(CART_KEY);
  } else {
    // Checkout finished (done panel has no cart form) — the sale is safe.
    localStorage.removeItem(CART_KEY);
  }
});
function nimbusRestoreCart(root) {
  const panel = root.querySelector ? root.querySelector('#cart-panel') : null;
  if (!panel || !window.htmx) return;
  const cart = panel.querySelector('input[name="cart"]');
  const saved = localStorage.getItem(CART_KEY);
  if (cart && saved && (!cart.value || cart.value === '[]')) {
    htmx.ajax('POST', '/pos/cart', {
      target: '#cart-panel',
      values: { cart: saved, op: 'recalc' },
    });
    showToast('Košarica je vraćena nakon prekida.');
  }
}

// ---- POS screen init: runs on full loads AND boosted navigations ----------
// (hx-boost swaps <body>, so DOMContentLoaded never fires again).
function nimbusPosInit(root) {
  const layout = root.querySelector ? root.querySelector('#pos-layout') : null;
  if (!layout) return;
  nimbusRestoreCart(layout);
  // Remembered group chip (per device).
  let saved = null;
  try { saved = localStorage.getItem('nimbus_pos_g'); } catch (e) { /* ignore */ }
  const cur = document.getElementById('pos-g');
  if (saved !== null && cur && saved !== cur.value) {
    const b = document.querySelector('#pos-chips .chip[data-g="' + saved + '"]');
    if (b) b.click();
  }
}
document.addEventListener('htmx:load', (e) => {
  const el = e.detail.elt;
  if (el === document.body || (el.querySelector && el.querySelector('#pos-layout')) || (el.id === 'pos-layout')) nimbusPosInit(el);
});
document.addEventListener('DOMContentLoaded', () => nimbusPosInit(document));

function nimbusPosGroup(btn) {
  const g = btn.dataset.g;
  const hidden = document.getElementById('pos-g');
  if (hidden) hidden.value = g;
  const q = document.getElementById('pos-q');
  if (q) q.value = '';
  for (const b of btn.parentElement.querySelectorAll('.chip')) b.classList.toggle('sel', b === btn);
  try { localStorage.setItem('nimbus_pos_g', g); } catch (e) { /* ignore */ }
  btn.scrollIntoView({ inline: 'nearest', block: 'nearest' });
}

// ---- phone cart sheet -------------------------------------------------------
function nimbusCartSheet(open) {
  const cart = document.getElementById('pos-cart');
  const bd = document.getElementById('cart-backdrop');
  if (!cart) return;
  const on = open === undefined ? !cart.classList.contains('open') : !!open;
  cart.classList.toggle('open', on);
  if (bd) bd.classList.toggle('open', on);
}
document.addEventListener('htmx:afterSwap', (e) => {
  if (!e.detail.target || e.detail.target.id !== 'cart-panel') return;
  const panel = e.detail.target;
  if (panel.querySelector('#checkout-done')) { nimbusCartSheet(true); return; }
  const bar = panel.querySelector('.cart-bar');
  if (bar && bar.dataset.lines === '0') nimbusCartSheet(false);
});

// ---- theme (per device): light | dark | auto → <html data-theme> --------------
function nimbusTheme(v) {
  if (v === 'light' || v === 'dark') document.documentElement.dataset.theme = v;
  else { delete document.documentElement.dataset.theme; v = 'auto'; }
  try { localStorage.setItem('nimbus-theme', v); } catch (e) { /* private mode */ }
  nimbusThemeSeg(document);
}
function nimbusThemeSeg(root) {
  let v = 'auto';
  try { v = localStorage.getItem('nimbus-theme') || 'auto'; } catch (e) { /* ignore */ }
  if (v !== 'light' && v !== 'dark') v = 'auto';
  (root.querySelectorAll ? root : document).querySelectorAll('[data-theme-seg] button').forEach((b) => b.classList.toggle('sel', b.dataset.themeVal === v));
}
document.addEventListener('htmx:load', (e) => nimbusThemeSeg(e.detail.elt || document));
document.addEventListener('DOMContentLoaded', () => nimbusThemeSeg(document));

// ---- sidebar collapse (icons only — more grid room on tablets) -----------
// State class sits on <html> so hx-boost body swaps keep it; the inline head
// script in base.html restores it from localStorage on full page loads.
function nimbusToggleNav() {
  const min = document.documentElement.classList.toggle('nav-collapsed');
  // Explicit 'min' / 'max' so a tablet (collapsed by default) remembers an expand too.
  try { localStorage.setItem('nimbus-nav', min ? 'min' : 'max'); } catch (e) { /* private mode */ }
}

// ---- checkout confirmation ------------------------------------------------
// Every payment method funnels through one preview dialog: the sale is only
// finalized (fiscalized, eRačun sent) by the explicit "Izdaj račun" button.
function nimbusConfirmPay(method, partnerId, partnerName, voucher) {
  const d = document.getElementById('checkout-confirm');
  if (!d) return;
  const isPartner = method === 'partner';
  const totalEl = document.getElementById('pos-total');
  const total = parseFloat((totalEl && totalEl.dataset.total) || '0');
  // Automatic poklon bon on the customer's/card's balance (cart option on):
  // the plain Gotovina/Kartica buttons carry it; a fully covered sale is "O".
  if (!voucher && !isPartner && totalEl && totalEl.dataset.voucherIds && parseFloat(totalEl.dataset.voucherAmount || '0') > 0) {
    const amt = parseFloat(totalEl.dataset.voucherAmount);
    voucher = {
      ids: totalEl.dataset.voucherIds,
      label: totalEl.dataset.voucherLabel || '',
      amount: amt.toFixed(2),
      remainder: Math.max(0, total - amt).toFixed(2),
    };
  }
  if (voucher && parseFloat(voucher.remainder) <= 0.005 && (method === 'cash' || method === 'card')) method = 'other';
  document.getElementById('pay-method').value = isPartner ? 'transfer' : method;
  document.getElementById('pay-partner').value = isPartner ? partnerId : '';
  // Voucher legs are set only by nimbusVoucherApply; any other path clears them.
  const vIds = document.getElementById('pay-voucher-ids');
  const vAmt = document.getElementById('pay-voucher-amount');
  if (vIds && vAmt) {
    vIds.value = voucher ? voucher.ids : '';
    vAmt.value = voucher ? voucher.amount : '';
  }
  const labels = { cash: 'Gotovina', card: 'Kartica', transfer: 'Transakcijski račun', other: 'Poklon bon' };
  document.getElementById('confirm-method').textContent =
    isPartner ? partnerName : (voucher && method !== 'other' ? 'Bon + ' + labels[method]
      : (method === 'other' && !voucher ? 'Predujam · bez naplate' : (labels[method] || method)));
  const vRow = document.getElementById('confirm-voucher');
  const dueRow = document.getElementById('confirm-due');
  if (vRow && dueRow) {
    vRow.hidden = !voucher;
    // The remainder line only earns its place when a tip makes the charge differ from it.
    dueRow.hidden = true;
    if (voucher) {
      document.getElementById('confirm-voucher-code').textContent = voucher.label;
      document.getElementById('confirm-voucher-amt').textContent = '−' + voucher.amount.replace('.', ',') + ' €';
      document.getElementById('confirm-due-amt').textContent = voucher.remainder.replace('.', ',') + ' €';
    }
  }
  document.getElementById('confirm-cash').hidden = method !== 'cash';
  const tr = document.getElementById('confirm-transfer');
  if (tr) tr.hidden = method !== 'transfer';
  document.getElementById('confirm-partner').hidden = !isPartner;
  const cust = document.getElementById('confirm-customer');
  if (cust) cust.hidden = isPartner;
  if (isPartner) document.getElementById('confirm-partner-name').textContent = partnerName;
  // Per-method fields: always reset so a cancelled flow can't leak values
  // (a stale buyer_ref would otherwise be stored on a cash invoice).
  const tendered = document.getElementById('cash-tendered');
  if (tendered) tendered.value = '';
  const buyerRef = document.getElementById('confirm-buyer-ref');
  if (buyerRef) buyerRef.value = '';
  document.getElementById('cash-change').textContent = '';
  // Tip lives in the cart form but doesn't trigger a re-render — read it live.
  const tipInput = document.querySelector('#cart-form input[name="tip"]');
  const tip = parseFloat(((tipInput && tipInput.value) || '0').replace(',', '.'));
  const tipRow = document.getElementById('confirm-tip');
  const chargeRow = document.getElementById('confirm-charge');
  const showTip = !isPartner && tip > 0;
  if (tipRow) {
    tipRow.hidden = !showTip;
    if (showTip) {
      document.getElementById('confirm-tip-amt').textContent =
        tip.toFixed(2).replace('.', ',') + ' €';
    }
  }
  // Receipt − bon + tip = the one amount keyed into the terminal / taken in
  // cash. Always shown, bold: the cashier never has to add the tip themselves.
  if (chargeRow) {
    chargeRow.hidden = isPartner;
    const due = total - (voucher ? parseFloat(voucher.amount || '0') : 0) + (showTip ? tip : 0);
    let label = 'Za naplatu';
    if (method === 'card') label = 'Za naplatu karticom';
    else if (method === 'cash') label = 'Za naplatu gotovinom';
    else if (method === 'transfer') label = 'Na transakcijski račun';
    else if (method === 'other') label = showTip ? 'Za naplatu gotovinom (napojnica)' : 'Plaćeno bonom — ništa za naplatu';
    if (showTip && method !== 'other') label += ' (račun + napojnica)';
    if (showTip && voucher && dueRow) dueRow.hidden = false;
    document.getElementById('confirm-charge-label').textContent = label;
    document.getElementById('confirm-charge-amt').textContent = due.toFixed(2).replace('.', ',') + ' €';
    chargeRow.classList.toggle('zero', due <= 0.005);
  }
  nimbusQuickCash(voucher, showTip ? tip : 0);
  document.getElementById('confirm-issue').textContent =
    isPartner ? '📨 Izdaj eRačun' : '🧾 Izdaj račun';
  d.showModal();
}

// Quick tender buttons from the amount due: exact, then the next banknotes.
function nimbusQuickCash(voucher, tip) {
  const box = document.getElementById('quick-cash');
  const totalEl = document.getElementById('pos-total');
  if (!box || !totalEl) return;
  // A cash tip is taken together with the receipt: the exact amount includes it.
  const due = parseFloat(totalEl.dataset.total || '0') - (voucher ? parseFloat(voucher.amount || '0') : 0) + (tip || 0);
  const opts = [];
  const push = (v) => { if (v >= due - 0.001 && !opts.some((o) => Math.abs(o - v) < 0.001)) opts.push(v); };
  push(Math.round(due * 100) / 100);
  for (const step of [5, 10, 20, 50, 100]) push(Math.ceil((due + 0.001) / step) * step);
  box.innerHTML = '';
  for (const v of opts.slice(0, 5)) {
    const b = document.createElement('button');
    b.type = 'button'; b.className = 'btn secondary';
    b.textContent = (Math.abs(v - due) < 0.001 ? 'Točno ' : '') + v.toFixed(2).replace('.', ',').replace(/,00$/, '');
    b.onclick = () => nimbusCashSet(v.toFixed(2));
    box.appendChild(b);
  }
}

// ---- cash tender / change ------------------------------------------------
function nimbusCashSet(v) {
  const t = document.getElementById('cash-tendered');
  if (!t) return;
  t.value = String(v);
  nimbusCashChange();
}
function nimbusCashChange() {
  const totalEl = document.getElementById('pos-total');
  const t = document.getElementById('cash-tendered');
  const out = document.getElementById('cash-change');
  if (!totalEl || !t || !out) return;
  // Cash due is the total less whatever a voucher covers.
  const vAmt = document.getElementById('pay-voucher-amount');
  // A cash tip is handed over with the receipt, so it counts against the tender.
  const tipInput = document.querySelector('#cart-form input[name="tip"]');
  const tip = parseFloat(((tipInput && tipInput.value) || '0').replace(',', '.')) || 0;
  const total = parseFloat(totalEl.dataset.total || '0') - parseFloat((vAmt && vAmt.value) || '0') + (tip > 0 ? tip : 0);
  const paid = parseFloat((t.value || '0').replace(',', '.'));
  if (!isNaN(paid) && paid >= total) {
    out.textContent = 'Povrat: ' + (paid - total).toFixed(2).replace('.', ',') + ' €';
  } else {
    out.textContent = '';
  }
}

// ---- poklon bon: sale dialog + payment by voucher ---------------------------
function nimbusVoucherAmount(v) {
  const i = document.getElementById('voucher-sell-amount');
  if (i) { i.value = String(v); }
  // Amount chosen → the scanner goes into the card field next.
  const q = document.getElementById('sell-holder-q');
  if (q) q.focus();
}
// Poklon bon sale dialog (tile / toolbar button): amount first.
// Predujam dialog: shows the cart's customer when one is selected, otherwise
// the new-customer fields (name + phone) — a deposit is never anonymous.
function nimbusDepositOpen() {
  const d = document.getElementById('deposit-dialog');
  if (!d) return;
  const cust = document.querySelector('#cart-form .cart-customer-name');
  const have = document.getElementById('deposit-cust-have');
  const fresh = document.getElementById('deposit-cust-new');
  const name = cust ? cust.textContent.trim() : '';
  if (have) { have.hidden = !name; const slot = have.querySelector('span'); if (slot) slot.textContent = name ? 'Kupac: ' + name : ''; }
  if (fresh) fresh.hidden = !!name;
  if (!d.open) d.showModal();
  const a = document.getElementById('deposit-amount');
  if (a) a.focus();
}
function nimbusDepositAmount(v) {
  const a = document.getElementById('deposit-amount');
  if (a) { a.value = String(v); a.focus(); }
}
function nimbusVoucherSellOpen() {
  const d = document.getElementById('voucher-sell-dialog');
  if (!d) return;
  if (!d.open) d.showModal();
  const a = document.getElementById('voucher-sell-amount');
  if (a) a.focus();
}
function nimbusVoucherSellReset() {
  const f = document.getElementById('voucher-sell-form');
  if (f) f.reset();
  nimbusVoucherHolder('sell', 0, '', '');
  nimbusVoucherSellBack();
}
// The form may only submit once a payment was confirmed on step 4 (the
// cash/card buttons open that step; Enter in a text field must not skip it).
function nimbusVoucherSellReady() {
  const p = document.getElementById('sell-payment');
  return !!(p && p.value);
}
function nimbusVoucherSellBack() {
  const p = document.getElementById('sell-payment');
  if (p) p.value = '';
  const steps = document.getElementById('voucher-sell-steps');
  const conf = document.getElementById('voucher-sell-confirm');
  const go = document.getElementById('voucher-sell-go');
  if (steps) steps.hidden = false;
  if (conf) conf.hidden = true;
  if (go) go.disabled = false;
}
function nimbusVoucherEsc(s) {
  return String(s).replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));
}
// Step 4: spell out what the sale does (issuer, amount, card, money, slips)
// and only then let the cashier issue the bon.
function nimbusVoucherConfirm(pay) {
  const f = document.getElementById('voucher-sell-form');
  const amtEl = document.getElementById('voucher-sell-amount');
  if (!f || !amtEl) return;
  const amt = parseFloat((amtEl.value || '').trim().replace(/\./g, '').replace(',', '.').replace(/[^0-9.]/g, ''));
  if (!(amt >= 10 && amt <= 1000)) {
    amtEl.setCustomValidity('Iznos bona: 10,00 – 1.000,00 €');
    amtEl.reportValidity();
    setTimeout(() => amtEl.setCustomValidity(''), 2000);
    amtEl.focus();
    return;
  }
  const esc = nimbusVoucherEsc;
  const eur = amt.toLocaleString('hr-HR', { minimumFractionDigits: 2, maximumFractionDigits: 2 }) + ' €';
  const issuer = f.dataset.issuer || '';
  const holderId = parseInt(document.getElementById('sell-holder-id').value || '0', 10) || 0;
  const uid = (document.getElementById('sell-card-uid').value || '').trim();
  const holderSlot = document.querySelector('#sell-holder-name span');
  const holder = ((holderSlot && holderSlot.textContent) || '').replace(/^Bon ide na karticu:\s*/, '').trim();
  const email = (f.elements['buyer_email'].value || '').trim();
  const recipient = (f.elements['recipient_name'].value || '').trim();
  const buyer = (f.elements['buyer_name'].value || '').trim();
  let card;
  if (holderId > 0) {
    card = '<b>Postojeća loyalty kartica</b> klijenta <b>' + esc(holder) + '</b> — bon se puni na tu karticu; troši se skeniranjem kartice u košarici.';
  } else if (uid) {
    card = '<b>Nova (neregistrirana) kartica ' + esc(uid) + '</b> iz serije tiskanih kartica — bon je na kartici, kupac je može registrirati poslije.';
  } else {
    card = '<b>Bez kartice</b> — papirnati bon s kodom na ispisu' + (email ? ' + PDF bona na <b>' + esc(email) + '</b>' : '') + '.';
  }
  const money = pay === 'cash'
    ? 'Uzmite <b>' + eur + '</b> gotovine — ide u ladicu i u Blagajni se vodi kao „Poklon bon – gotovina“.'
    : 'Naplatite <b>' + eur + '</b> na POS terminalu.';
  const rows = [
    ['Što', '<b>Novi poklon bon ' + eur + '</b>' + (recipient ? ' za <b>' + esc(recipient) + '</b>' : '') + (buyer ? ', kupuje ' + esc(buyer) : '') + '. Vrijedi 12 mjeseci u svim salonima, za sve usluge i proizvode.'],
    ['Izdaje', '<b>' + esc(issuer) + '</b> (firma ove kase).'],
    ['Kartica', card],
    ['Naplata', money + ' <b>Fiskalni račun se NE izdaje</b> — bon nije račun; PDV i račun idu tek kad se bon iskoristi.'],
    ['Ispis', 'Pisač ispisuje <b>2 trake</b>: <b>1. Potvrda ZA SALON</b> — potpišite i zadržite uz dnevni utržak · <b>2. Potvrda ZA KUPCA + bon</b> — dajte kupcu.'],
  ];
  const box = document.getElementById('voucher-sell-summary');
  box.innerHTML = rows.map((r) => '<div class="sell-summary-row"><span>' + r[0] + '</span><span>' + r[1] + '</span></div>').join('');
  const go = document.getElementById('voucher-sell-go');
  const goLabel = go && go.querySelector('span');
  if (goLabel) goLabel.textContent = 'Potvrdi — izdaj bon · ' + (pay === 'cash' ? 'Gotovina' : 'Kartica') + ' ' + eur;
  go.dataset.pay = pay;
  document.getElementById('voucher-sell-steps').hidden = true;
  document.getElementById('voucher-sell-confirm').hidden = false;
  go.focus();
}
function nimbusVoucherSellGo() {
  const go = document.getElementById('voucher-sell-go');
  const p = document.getElementById('sell-payment');
  const f = document.getElementById('voucher-sell-form');
  if (!go || !p || !f || !go.dataset.pay) return;
  p.value = go.dataset.pay;
  go.disabled = true;
  if (window.htmx) htmx.trigger(f, 'submit');
}
function nimbusVoucherOpen(code) {
  const d = document.getElementById('voucher-dialog');
  if (!d) return;
  const input = document.getElementById('voucher-code-input');
  const result = document.getElementById('voucher-result');
  if (result) result.innerHTML = '';
  // A card held by the cart (unregistered) is looked up like a scan.
  const cardEl = document.getElementById('voucher-card-uid');
  if (!code && cardEl && cardEl.dataset.uid) code = cardEl.dataset.uid;
  if (input) input.value = code || '';
  d.showModal();
  // A scanned code, or a customer already picked in the cart, looks up right away.
  const hasCustomer = !!document.getElementById('voucher-customer-id');
  if ((code || hasCustomer) && window.htmx) htmx.trigger(document.getElementById('voucher-lookup-form'), 'submit');
}
// Selected vouchers → the amount they can cover (capped at the sale total).
function nimbusVoucherPicked() {
  const picks = Array.from(document.querySelectorAll('.voucher-pick:checked'));
  return {
    ids: picks.map((p) => p.dataset.id).join(','),
    cover: picks.reduce((s, p) => s + parseFloat(p.dataset.balance || '0'), 0),
  };
}
function nimbusVoucherCalc() {
  const use = document.getElementById('voucher-use');
  if (!use) return;
  const total = parseFloat(use.dataset.total || '0');
  const max = Math.min(nimbusVoucherPicked().cover, total);
  let v = parseFloat((use.value || '0').replace(',', '.'));
  if (isNaN(v) || v < 0) v = 0;
  if (v > max) { v = max; use.value = max.toFixed(2); }
  const rest = Math.max(0, total - v);
  document.getElementById('voucher-rest').textContent = rest.toFixed(2).replace('.', ',');
  document.getElementById('voucher-split').hidden = rest <= 0.005 || v <= 0;
  document.getElementById('voucher-full').hidden = rest > 0.005 || v <= 0;
}
function nimbusVoucherApply(method) {
  const use = document.getElementById('voucher-use');
  const total = parseFloat((use && use.dataset.total) || '0');
  const picked = nimbusVoucherPicked();
  let amount = parseFloat(((use && use.value) || '0').replace(',', '.'));
  if (!picked.ids) { showToast('Odaberite barem jedan bon.'); return; }
  if (isNaN(amount) || amount <= 0) { showToast('Unesite iznos koji se plaća bonom.'); return; }
  const remainder = Math.max(0, total - amount);
  const n = picked.ids.split(',').length;
  const d = document.getElementById('voucher-dialog');
  if (d) d.close();
  nimbusConfirmPay(method, null, null, {
    ids: picked.ids,
    label: n > 1 ? '(' + n + ' bona)' : '',
    amount: amount.toFixed(2),
    remainder: remainder.toFixed(2),
  });
}
// A card scan that matched exactly one holder row is picked without another tap.
document.addEventListener('htmx:afterSettle', (e) => {
  const t = e.detail && e.detail.target;
  const pick = t && t.querySelector && t.querySelector('[data-autopick]');
  if (pick) pick.click();
});
// Customer picker in the sell / transfer / assign dialogs (loyalty card holder).
function nimbusVoucherHolder(target, id, name, uid) {
  const idEl = document.getElementById(target + '-holder-id');
  const uidEl = document.getElementById(target + '-card-uid');
  const nameEl = document.getElementById(target + '-holder-name');
  const q = document.getElementById(target + '-holder-q');
  const res = document.getElementById(target + '-holder-results');
  if (idEl) idEl.value = id > 0 ? id : '';
  if (uidEl) uidEl.value = uid || '';
  const text = name ? 'Bon ide na karticu: ' + name + (uid && !name.includes(uid) ? ' (' + uid + ')' : '') : '';
  if (nameEl) {
    const slot = nameEl.querySelector('span');
    if (slot) { slot.textContent = text; nameEl.hidden = !text; } else { nameEl.textContent = text ? '🎁 ' + text : ''; }
  }
  if (q) q.value = '';
  if (res) res.innerHTML = '';
}
// A scanned voucher code in the product search opens the voucher payment
// (when a cart exists) — the scanner types the code and sends Enter.
document.addEventListener('keydown', (e) => {
  if (e.key !== 'Enter') return;
  const q = e.target;
  if (!(q instanceof HTMLInputElement) || q.name !== 'q') return;
  const layout = document.getElementById('pos-layout');
  const prefix = (layout && layout.dataset.voucherPrefix) || '';
  const raw = (q.value || '').trim();
  // QR of a loyalty card (…/loyalty/UID) scanned into the product search → customer.
  const card = raw.match(/\/loyalty\/([A-Za-z0-9]+)/);
  if (card) {
    e.preventDefault();
    q.value = '';
    const cq = document.getElementById('customer-q');
    if (cq) { cq.value = card[1]; cq.dispatchEvent(new Event('search', { bubbles: true })); cq.focus(); }
    else nimbusVoucherOpen(card[1]);
    return;
  }
  const bon = raw.match(/\/bon\/([A-Za-z0-9-]+)/);
  const norm = (bon ? bon[1] : raw).toUpperCase().replace(/[^0-9A-Z]/g, '');
  if (norm.length === prefix.length + 9 && norm.startsWith(prefix)) {
    e.preventDefault();
    q.value = '';
    if (document.getElementById('voucher-dialog')) nimbusVoucherOpen(norm);
    else showToast('Košarica je prazna — prvo dodajte stavke, zatim bon.');
  }
});

// ---- admin: user table row actions -----------------------------------------
function nimbusEditUser(btn) {
  const d = btn.dataset;
  const f = document.getElementById('user-form');
  if (!f) return;
  const el = f.elements;
  el['id'].value = d.id;
  el['username'].value = d.username;
  el['username'].readOnly = true; // username is fixed once created
  el['display_name'].value = d.name;
  el['oib'].value = d.oib;
  el['role'].value = d.role;
  el['office_id'].value = d.office;
  el['active'].checked = d.active === 'true';
  el['password'].value = '';
  document.getElementById('user-details').open = true;
  document.getElementById('user-form-label').textContent =
    'Uređivanje: ' + d.name;
  f.scrollIntoView({ behavior: 'smooth', block: 'center' });
  el['display_name'].focus();
}
function nimbusNewUser() {
  const f = document.getElementById('user-form');
  if (!f) return;
  f.reset();
  f.elements['id'].value = '';
  f.elements['username'].readOnly = false;
  document.getElementById('user-form-label').textContent = '';
}

// ---- KPD classification picker (product editor) ----------------------------
function nimbusPickKpd(btn) {
  const wrap = btn.closest('.kpd-picker');
  const input = wrap.querySelector('input[name="kpd"]');
  input.value = btn.dataset.code;
  wrap.querySelector('.kpd-results').innerHTML = '';
}
document.addEventListener('click', (e) => {
  if (!e.target.closest('.kpd-picker')) {
    document.querySelectorAll('.kpd-results').forEach((el) => { el.innerHTML = ''; });
  }
});

// ---- admin: company table row actions --------------------------------------
function nimbusEditCompany(btn) {
  const d = btn.dataset;
  const f = document.getElementById('company-form');
  if (!f) return;
  const el = f.elements;
  el['id'].value = d.id;
  el['name'].value = d.name;
  el['oib'].value = d.oib;
  el['iban'].value = d.iban;
  if (el['phone']) el['phone'].value = d.phone || '';
  el['address'].value = d.address;
  el['city'].value = d.city;
  el['cash_max'].value = d.cashmax;
  el['vat_liable'].checked = d.vat === 'true';
  el['einvoice_auto'].checked = d.einvoice === 'true';
  el['pdf_payment_slip'].checked = d.slip === 'true';
  document.getElementById('company-details').open = true;
  document.getElementById('company-form-label').textContent =
    'Uređivanje: ' + d.name;
  f.scrollIntoView({ behavior: 'smooth', block: 'center' });
  el['name'].focus();
}
function nimbusNewCompany() {
  const f = document.getElementById('company-form');
  if (!f) return;
  f.reset();
  f.elements['id'].value = '';
  document.getElementById('company-form-label').textContent = '';
}

// ---- orders: supplier table row actions -------------------------------------
function nimbusEditSupplier(btn) {
  const d = btn.dataset;
  const f = document.getElementById('supplier-form');
  if (!f) return;
  const el = f.elements;
  el['id'].value = d.id;
  el['name'].value = d.name;
  el['oib'].value = d.oib;
  el['email'].value = d.email;
  el['phone'].value = d.phone;
  el['address'].value = d.address;
  el['active'].checked = d.active === 'true';
  document.getElementById('supplier-details').open = true;
  document.getElementById('supplier-form-label').textContent = 'Uređivanje: ' + d.name;
  f.scrollIntoView({ behavior: 'smooth', block: 'center' });
  el['name'].focus();
}
function nimbusNewSupplier() {
  const f = document.getElementById('supplier-form');
  if (!f) return;
  f.reset();
  f.elements['id'].value = '';
  document.getElementById('supplier-form-label').textContent = '';
}

// Context dialogs close on a backdrop tap (Esc already works natively).
document.addEventListener('click', (e) => {
  const d = e.target;
  if (!(d instanceof HTMLDialogElement) || !d.open || !d.classList.contains('dlg-dismiss')) return;
  const r = d.getBoundingClientRect();
  if (e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom) d.close();
});


// ---- native share of the invoice PDF (WhatsApp/Viber on phones) --------------
async function nimbusShareInvoice(id, number) {
  try {
    const res = await fetch('/invoices/' + id + '/pdf');
    const blob = await res.blob();
    const file = new File([blob], 'Racun-' + number.replace(/\//g, '-') + '.pdf', { type: 'application/pdf' });
    if (navigator.canShare && navigator.canShare({ files: [file] })) {
      await navigator.share({ files: [file], title: 'Račun ' + number });
    } else {
      await navigator.share({ title: 'Račun ' + number, url: location.origin + '/invoices/' + id + '/pdf' });
    }
  } catch (e) {
    if (e && e.name !== 'AbortError') showToast('Dijeljenje nije uspjelo.');
  }
}

// ---- register: movement dialog + day-close difference preview -------------
function nimbusMovement(kind, title) {
  const d = document.getElementById('mov-dlg');
  if (!d) return;
  document.getElementById('mov-kind').value = kind;
  document.getElementById('mov-title').textContent = title;
  document.getElementById('mov-amount').value = '';
  d.showModal();
  setTimeout(() => document.getElementById('mov-amount').focus(), 50);
}
function nimbusCloseDiff(input) {
  const out = document.getElementById('close-diff');
  const exp = parseFloat(input.dataset.expected || '0');
  const v = parseFloat((input.value || '').replace(',', '.'));
  if (!out) return;
  if (isNaN(v)) { out.textContent = ''; return; }
  const d = v - exp;
  out.textContent = Math.abs(d) < 0.005 ? 'Stanje se slaže.' : (d > 0 ? 'Višak ' : 'Manjak ') + Math.abs(d).toFixed(2).replace('.', ',') + ' €';
  out.style.color = Math.abs(d) < 0.005 ? 'var(--success)' : (d > 0 ? 'var(--warn)' : 'var(--danger)');
}

// ---- products: bulk group bar --------------------------------------------
function nimbusBulkBar() {
  const n = document.querySelectorAll('.bulk-pick:checked').length;
  const bar = document.getElementById('bulk-form');
  if (!bar) return;
  bar.hidden = n === 0;
  const c = document.getElementById('bulk-count');
  if (c) c.textContent = n;
}

// ---- settings tabs (hash-based; survives hx-boost) ----------------------------
function nimbusTabsInit(root) {
  const bar = (root.querySelector ? root.querySelector('#admin-tabs') : null) || document.getElementById('admin-tabs');
  if (!bar) return;
  const show = (name) => {
    let found = false;
    document.querySelectorAll('.tab-pane').forEach((p) => { const on = p.dataset.pane === name; p.hidden = !on; if (on) found = true; });
    if (!found) { document.querySelectorAll('.tab-pane').forEach((p, i) => { p.hidden = i !== 0; }); name = document.querySelector('.tab-pane').dataset.pane; }
    bar.querySelectorAll('.tab-link').forEach((a) => a.classList.toggle('active', a.dataset.tab === name));
  };
  bar.querySelectorAll('.tab-link').forEach((a) => a.addEventListener('click', (e) => { e.preventDefault(); history.replaceState(null, '', '#' + a.dataset.tab); show(a.dataset.tab); }));
  const hash = (location.hash || '').replace('#', '');
  // Anchors from the rest of the app (#offices-card, #registers-card) map to their tab.
  const alias = { 'offices-card': 'poslovnice', 'registers-card': 'blagajne', 'users-card': 'korisnici', 'companies-card': 'tvrtke', 'vouchers': 'bonovi' };
  show(alias[hash] || hash);
}
document.addEventListener('htmx:load', (e) => { const el = e.detail.elt; if (el === document.body || (el.querySelector && el.querySelector('#admin-tabs'))) nimbusTabsInit(el); });
document.addEventListener('DOMContentLoaded', () => nimbusTabsInit(document));
window.addEventListener('hashchange', () => nimbusTabsInit(document));

function nimbusFilterUsers(q) {
  const table = document.getElementById('users-table');
  if (!table) return;
  const input = table.closest('#users-card').querySelector('input[type="search"]');
  const text = (q !== undefined ? q : (input ? input.value : '')).toLowerCase().trim();
  const showBlocked = document.getElementById('show-blocked') && document.getElementById('show-blocked').checked;
  table.querySelectorAll('tbody tr').forEach((tr) => {
    const okText = !text || (tr.dataset.name || '').toLowerCase().includes(text);
    const okActive = showBlocked || tr.dataset.active === 'true';
    tr.hidden = !(okText && okActive);
  });
}

// ---- camera QR/barcode scan → fills an input and fires its htmx trigger -------
// Loyalty cards carry a QR with https://studiomarcela.hr/loyalty/<UID>; the
// UID is what the customer search understands. Uses the native
// BarcodeDetector where available (Android Chrome), jsQR otherwise.
let nimbusQrStream = null, nimbusQrTimer = null;
async function nimbusQrScan(inputId) {
  const dlg = document.getElementById('qr-dlg');
  const video = document.getElementById('qr-video');
  const status = document.getElementById('qr-status');
  if (!dlg || !video) return;
  if (!navigator.mediaDevices || !navigator.mediaDevices.getUserMedia) { showToast('Kamera nije dostupna u ovom pregledniku.'); return; }
  dlg.showModal();
  status.textContent = 'Usmjerite kameru na QR kod kartice…';
  try {
    nimbusQrStream = await navigator.mediaDevices.getUserMedia({ video: { facingMode: 'environment' }, audio: false });
  } catch (e) { status.textContent = 'Pristup kameri odbijen.'; return; }
  video.srcObject = nimbusQrStream;
  await video.play();
  const done = (text) => {
    nimbusQrStop();
    const m = text.match(/loyalty\/([A-Za-z0-9]+)/);
    const value = m ? m[1] : text.trim();
    const input = document.getElementById(inputId) || document.querySelector('[name="customer_q"]') || document.querySelector('[name="q"]');
    if (input) { input.value = value; input.dispatchEvent(new Event('input', { bubbles: true })); input.dispatchEvent(new Event('search', { bubbles: true })); }
    showToast('Kartica očitana: ' + value);
  };
  if ('BarcodeDetector' in window) {
    const det = new BarcodeDetector({ formats: ['qr_code', 'code_128', 'ean_13'] });
    nimbusQrTimer = setInterval(async () => {
      try { const codes = await det.detect(video); if (codes.length) done(codes[0].rawValue); } catch (e) { /* frame not ready */ }
    }, 300);
    return;
  }
  if (!window.jsQR) {
    await new Promise((res) => { const s = document.createElement('script'); s.src = '/static/js/jsqr.min.js'; s.onload = res; s.onerror = res; document.head.appendChild(s); });
  }
  if (!window.jsQR) { status.textContent = 'Skener nije dostupan.'; return; }
  const canvas = document.createElement('canvas'); const ctx = canvas.getContext('2d', { willReadFrequently: true });
  nimbusQrTimer = setInterval(() => {
    if (video.readyState < 2) return;
    canvas.width = video.videoWidth; canvas.height = video.videoHeight;
    ctx.drawImage(video, 0, 0);
    const img = ctx.getImageData(0, 0, canvas.width, canvas.height);
    const code = jsQR(img.data, img.width, img.height, { inversionAttempts: 'dontInvert' });
    if (code && code.data) done(code.data);
  }, 250);
}
function nimbusQrStop() {
  if (nimbusQrTimer) { clearInterval(nimbusQrTimer); nimbusQrTimer = null; }
  if (nimbusQrStream) { nimbusQrStream.getTracks().forEach((t) => t.stop()); nimbusQrStream = null; }
  const dlg = document.getElementById('qr-dlg');
  if (dlg && dlg.open) dlg.close();
}

// ---- PWA install ("Dodaj na početni zaslon") ------------------------------
// Chromium (Chrome, Samsung Internet on the salon tablets) fires
// beforeinstallprompt; we keep the event and replay it from our own button.
// Once the app runs standalone/fullscreen the buttons stay hidden.
let nimbusInstallEvt = null;
function nimbusIsInstalled() {
  return window.matchMedia('(display-mode: standalone)').matches
    || window.matchMedia('(display-mode: fullscreen)').matches
    || window.navigator.standalone === true;
}
function nimbusInstallButtons(root) {
  const show = !nimbusIsInstalled();
  (root && root.querySelectorAll ? root : document).querySelectorAll('[data-install-app]').forEach((el) => { el.hidden = !show; });
}
window.addEventListener('beforeinstallprompt', (e) => {
  e.preventDefault();
  nimbusInstallEvt = e;
  nimbusInstallButtons(document);
});
window.addEventListener('appinstalled', () => {
  nimbusInstallEvt = null;
  showToast('Nimbus je dodan na početni zaslon');
  document.querySelectorAll('[data-install-app]').forEach((el) => { el.hidden = true; });
});
document.addEventListener('htmx:load', (e) => nimbusInstallButtons(e.detail.elt || document));
document.addEventListener('DOMContentLoaded', () => nimbusInstallButtons(document));

async function nimbusInstallApp() {
  if (nimbusIsInstalled()) { showToast('Aplikacija je već instalirana'); return; }
  if (nimbusInstallEvt) {
    const evt = nimbusInstallEvt;
    nimbusInstallEvt = null; // prompt() works only once per event
    try {
      await evt.prompt();
      const c = await evt.userChoice;
      if (c && c.outcome !== 'accepted') showToast('Instalacija otkazana');
    } catch (err) {
      showToast('Instalacija nije uspjela — pokušajte kroz izbornik preglednika');
    }
    return;
  }
  const ua = navigator.userAgent;
  let msg;
  if (/SamsungBrowser/i.test(ua)) {
    msg = 'Samsung Internet: dodirnite izbornik (☰ dolje desno) → „Dodaj stranicu na” → „Početni zaslon”.';
  } else if (/iPhone|iPad/i.test(ua)) {
    msg = 'Safari: dodirnite „Dijeli” (kvadrat sa strelicom) → „Dodaj na početni zaslon”.';
  } else if (/Firefox/i.test(ua)) {
    msg = 'Firefox: dodirnite izbornik (⋮) → „Instaliraj” ili „Dodaj na početni zaslon”.';
  } else if (/Android/i.test(ua)) {
    msg = 'Chrome: dodirnite izbornik (⋮) → „Dodaj na početni zaslon” / „Instaliraj aplikaciju”.';
  } else {
    msg = 'Instalacija je dostupna u Chromeu/Edgeu (ikona u adresnoj traci) ili na tabletu kroz izbornik preglednika.';
  }
  window.alert(msg);
}
