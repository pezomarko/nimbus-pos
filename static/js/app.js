// Nimbus POS client glue: service worker, toasts, error surfacing.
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

document.addEventListener('htmx:responseError', (e) => {
  const xhr = e.detail.xhr;
  if (xhr.status === 422 && xhr.responseText) {
    // Validation errors render as an alert fragment near the trigger.
    showToast(xhr.responseText.replace(/<[^>]+>/g, '').trim());
  } else {
    showToast('Greška na poslužitelju (' + xhr.status + ')');
  }
});

document.addEventListener('htmx:sendError', () => showToast('Nema veze s poslužiteljem'));

window.addEventListener('offline', () => showToast('Offline — radnje nisu moguće'));
window.addEventListener('online', () => showToast('Ponovno online'));
