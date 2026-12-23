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
  const units = ['Б', 'КБ', 'МБ', 'ГБ', 'ТБ'];
  let unit = 0;
  while (bytes >= 1024 && unit < units.length - 1) {
    bytes /= 1024;
    unit++;
  }
  return bytes.toLocaleString('ru', { maximumFractionDigits: 1 }) + ' ' + units[unit];
}

export function fileRow(file, onRemove) {
  const row = $('entry').content.firstElementChild.cloneNode(true);
  row.querySelector('b').textContent = file.name;
  const saved = !desktop && !file.id;
  row.querySelector('small').textContent = formatSize(file.size) + (saved ? ' · Сохранено на Mac' : '');
  if (!file.id) return row;
  const action = document.createElement(desktop ? 'button' : 'a');
  const path = 'files/' + file.id;
  if (desktop) {
    action.title = 'Убрать из раздачи';
    action.innerHTML = '<svg><use href="#close"/></svg>';
    action.onclick = () => onRemove(file);
  } else {
    action.title = 'Скачать';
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
    $('pair-title').textContent = state.connected ? 'Телефон подключён' : 'Подключите телефон';
    $('pair-help').textContent = state.connected
      ? 'Для подключения ещё одного устройства отсканируйте этот QR-код.'
      : 'Подключитесь к тому же Wi-Fi, что и Mac, и отсканируйте код камерой телефона.';
  }
}

