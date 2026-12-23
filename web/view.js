export const $ = id => document.getElementById(id);
export const desktop = location.pathname === '/';

export function statusLabel(label, state) {
  $('status').textContent = label;
  $('status').className = state;
}

export function showError(message) {
  $('errors').textContent += message + '\n';
}

function formatSize(bytes) {
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  let unit = 0;
  while (bytes >= 1024 && unit < units.length - 1) {
    bytes /= 1024;
    unit++;
  }
  return bytes.toLocaleString('en', { maximumFractionDigits: 1 }) + ' ' + units[unit];
}

export function fileRow(file, onRemove) {
  const row = $('entry').content.firstElementChild.cloneNode(true);
  row.querySelector('b').textContent = file.name;
  const saved = !desktop && !file.id;
  row.querySelector('small').textContent = formatSize(file.size) + (saved ? ' · Saved to Mac' : '');
  if (!file.id) return row;
  const action = document.createElement(desktop ? 'button' : 'a');
  const path = 'files/' + file.id;
  if (desktop) {
    action.title = 'Stop sharing';
    action.innerHTML = '<svg><use href="#close"/></svg>';
    action.onclick = () => onRemove(file);
  } else {
    action.title = 'Download';
    action.href = path;
    action.download = file.name;
    action.innerHTML = '<svg><use href="#save"/></svg>';
  }
  action.setAttribute('aria-label', action.title + ': ' + file.name);
  row.append(action);
  return row;
}

export function render(state, onRemove) {
  const incoming = desktop ? state.received : state.files;
  $('received').replaceChildren(...incoming.map(file => fileRow(file)));
  $('empty').hidden = incoming.length > 0;
  document.body.classList.toggle('has-files', incoming.length > 0);
  if (desktop) {
    $('sent').replaceChildren(...state.files.map(file => fileRow(file, onRemove)));
    $('pair-title').textContent = state.connected ? 'Phone connected' : 'Connect your phone';
    $('pair-help').textContent = state.connected
      ? 'Scan this QR code to connect another device.'
      : 'Join the same Wi-Fi network as your Mac, then scan the code with your phone’s camera.';
  }
}

