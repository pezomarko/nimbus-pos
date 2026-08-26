// Nimbus POS client glue: service worker, toasts, offline banner, error
// surfacing, cart backup, cash tender helpers.
if ('serviceWorker' in navigator) {
  navigator.serviceWorker.register('/sw.js');
}

function showToast(msg) {
  const box = document.getElementById('toast');
  if (!box) return;
  const el = document.createElement('div');
  el.className = 't';
  el.textContent = msg;
  box.appendChild(el);
  setTimeout(() => el.remove(), 3500);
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
document.addEventListener('DOMContentLoaded', () => {
  const panel = document.getElementById('cart-panel');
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
});

// ---- sidebar collapse (icons only — more grid room on tablets) -----------
// State class sits on <html> so hx-boost body swaps keep it; the inline head
// script in base.html restores it from localStorage on full page loads.
function nimbusToggleNav() {
  const min = document.documentElement.classList.toggle('nav-collapsed');
  try {
    if (min) localStorage.setItem('nimbus-nav', 'min');
    else localStorage.removeItem('nimbus-nav');
  } catch (e) { /* private mode: state just won't persist */ }
}

// ---- checkout confirmation ------------------------------------------------
// Every payment method funnels through one preview dialog: the sale is only
// finalized (fiscalized, eRačun sent) by the explicit "Izdaj račun" button.
function nimbusConfirmPay(method, partnerId, partnerName, voucher) {
  const d = document.getElementById('checkout-confirm');
  if (!d) return;
  const isPartner = method === 'partner';
  document.getElementById('pay-method').value = isPartner ? 'transfer' : method;
  document.getElementById('pay-partner').value = isPartner ? partnerId : '';
  // Voucher legs are set only by nimbusVoucherApply; any other path clears them.
  const vIds = document.getElementById('pay-voucher-ids');
  const vAmt = document.getElementById('pay-voucher-amount');
  if (vIds && vAmt) {
    vIds.value = voucher ? voucher.ids : '';
    vAmt.value = voucher ? voucher.amount : '';
  }
  const labels = { cash: '💶 Gotovina', card: '💳 Kartica', transfer: '🏦 Transakcijski račun', other: '🎁 Poklon bon' };
  document.getElementById('confirm-method').textContent =
    isPartner ? '🤝 ' + partnerName : (voucher && method !== 'other' ? '🎁 Bon + ' + labels[method] : (labels[method] || method));
  const vRow = document.getElementById('confirm-voucher');
  const dueRow = document.getElementById('confirm-due');
  if (vRow && dueRow) {
    vRow.hidden = !voucher;
    dueRow.hidden = !voucher;
    if (voucher) {
      document.getElementById('confirm-voucher-code').textContent = voucher.label;
      document.getElementById('confirm-voucher-amt').textContent = '−' + voucher.amount.replace('.', ',') + ' €';
      document.getElementById('confirm-due-amt').textContent = voucher.remainder.replace('.', ',') + ' €';
    }
  }
  document.getElementById('confirm-cash').hidden = method !== 'cash';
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
  if (tipRow) {
    tipRow.hidden = isPartner || !(tip > 0);
    if (tip > 0) {
      document.getElementById('confirm-tip-amt').textContent =
        tip.toFixed(2).replace('.', ',') + ' €';
    }
  }
  document.getElementById('confirm-issue').textContent =
    isPartner ? '📨 Izdaj eRačun' : '🧾 Izdaj račun';
  d.showModal();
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
  const total = parseFloat(totalEl.dataset.total || '0') - parseFloat((vAmt && vAmt.value) || '0');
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
  if (i) { i.value = String(v); i.focus(); }
}
function nimbusVoucherOpen(code) {
  const d = document.getElementById('voucher-dialog');
  if (!d) return;
  const input = document.getElementById('voucher-code-input');
  const result = document.getElementById('voucher-result');
  if (result) result.innerHTML = '';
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
// Customer picker in the sell / transfer / assign dialogs (loyalty card holder).
function nimbusVoucherHolder(target, id, name, uid) {
  const idEl = document.getElementById(target + '-holder-id');
  const uidEl = document.getElementById(target + '-card-uid');
  const nameEl = document.getElementById(target + '-holder-name');
  const q = document.getElementById(target + '-holder-q');
  const res = document.getElementById(target + '-holder-results');
  if (idEl) idEl.value = id > 0 ? id : '';
  if (uidEl) uidEl.value = uid || '';
  if (nameEl) nameEl.textContent = '🎁 na kartici: ' + name + (uid ? ' (' + uid + ')' : '');
  if (q) q.value = name;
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
  const norm = (q.value || '').toUpperCase().replace(/[^0-9A-Z]/g, '');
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
    'Uređivanje: ' + d.name + ' (ID ' + d.id + ')';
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
  el['address'].value = d.address;
  el['city'].value = d.city;
  el['cash_max'].value = d.cashmax;
  el['vat_liable'].checked = d.vat === 'true';
  el['einvoice_auto'].checked = d.einvoice === 'true';
  el['pdf_payment_slip'].checked = d.slip === 'true';
  document.getElementById('company-details').open = true;
  document.getElementById('company-form-label').textContent =
    'Uređivanje: ' + d.name + ' (ID ' + d.id + ')';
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

// POS filter chips live in the toolbar (outside the htmx-swapped grid), so
// their active state and the hidden f input are maintained here.
function nimbusPosFilter(btn, f) {
  document.getElementById('pos-filter').value = f;
  for (const b of btn.parentElement.querySelectorAll('button')) b.classList.add('secondary');
  btn.classList.remove('secondary');
}
