export const $ = id => document.getElementById(id);
export const desktop = location.pathname === '/';

export function statusLabel(label, state) {
  const status = $('status');
  if (status.textContent !== label) status.textContent = label;
  if (status.className !== state) status.className = state;
}

export function showError(message) {
  $('errors').textContent += message + '\n';
}

export function showStopped() {
  statusLabel('Sharing stopped', '');
  document.querySelector('main').hidden = true;
  $('stop').hidden = true;
}

export function renderDesktopConnection(state, online) {
  const status = online ? 'Sharing is on' : state ? 'No local network' : 'Perebros disconnected';
  statusLabel(status, online ? 'online' : 'offline');
  const title = online && state.connected ? 'Phone connected' : 'Connect your phone';
  if ($('pair-title').textContent !== title) $('pair-title').textContent = title;
  const help = !state ? 'Waiting for Perebros to reconnect. Your files stay here.'
    : online ? 'Scan with your phone’s camera for browser access. Using the app? Choose Android app pairing below.'
    : 'Join a trusted Wi-Fi network or your phone’s hotspot. Your files stay here.';
  if ($('pair-help').textContent !== help) $('pair-help').textContent = help;
}

export function displayQr(id, svg) {
  const image = $(id);
  if (svg) image.src = 'data:image/svg+xml,' + encodeURIComponent(svg);
  else image.removeAttribute('src');
  image.parentElement.hidden = !svg;
}

export function showPhone() {
  $('out-title').textContent = 'To Mac';
  $('in-title').textContent = 'From Mac';
  $('empty').querySelector('span').textContent = 'Files from your Mac will appear here';
  $('speed-test').hidden = false;
}

function formatTraffic(bytes) {
  return bytes >= 1_000_000_000 ? `${bytes / 1_000_000_000} GB` : `${bytes / 1_000_000} MB`;
}

export function renderSpeedTraffic(bytes) {
  $('speed-traffic').textContent = `${formatTraffic(bytes)} each way, ${formatTraffic(bytes * 2)} total plus overhead. No files are saved.`;
}

export function formatSize(bytes) {
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  let unit = 0;
  while (bytes >= 1000 && unit < units.length - 1) {
    bytes /= 1000;
    unit++;
  }
  return bytes.toLocaleString('en', { maximumFractionDigits: 1 }) + ' ' + units[unit];
}

export function formatRate(bytesPerSecond) {
  const rate = bytesPerSecond / 1_000_000;
  return rate < 0.01 ? '<0.01 MB/s' : `${rate.toLocaleString('en', { maximumFractionDigits: rate < 1 ? 2 : 1 })} MB/s`;
}

export function transferMetrics(bytes, remaining, seconds) {
  const rate = seconds > 0 ? bytes / seconds : 0;
  if (rate <= 0) return '';
  if (remaining <= 0) return `${formatRate(rate)} · Finishing…`;
  const eta = Math.ceil(remaining / rate);
  const time = eta < 60 ? `${eta}s` : eta < 3600 ? `${Math.ceil(eta / 60)} min` : `${Math.ceil(eta / 3600)} hr`;
  return `${formatRate(rate)} · About ${time} left`;
}

export const chooseFile = () => $('picker').click();

export function beginUpload(files) {
  const progress = $('progress');
  progress.hidden = false;
  $('errors').textContent = '';
  const bar = progress.querySelector('progress');
  const label = $('upload-label');
  const detail = $('upload-rate');
  label.textContent = '';
  return {
    progress({ done, percent, bytes, remaining, seconds }) {
      const text = files.length === 1 ? files[0].name : `${done} of ${files.length} files processed`;
      if (label.textContent !== text) label.textContent = text;
      bar.value = percent;
      detail.textContent = done === files.length ? '' : transferMetrics(bytes, remaining, seconds) || 'Starting…';
    },
    sent(item) {
      if (!desktop) $('sent').prepend(fileRow(item));
    },
    failed(file) {
      showError(`Could not send “${file.name}”. Check your connection and the free space on your Mac.`);
    },
  };
}

export function fileRow(file, onRemove, decorate) {
  const row = $('entry').content.firstElementChild.cloneNode(true);
  row.querySelector('b').textContent = file.name;
  const saved = !desktop && !file.id;
  row.querySelector('small').textContent = formatSize(file.size) + (saved ? ' · Saved to Mac' : '');
  if (!file.id) return row;
  const action = document.createElement(desktop ? 'button' : 'a');
  const path = 'files/' + encodeURIComponent(file.id);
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
  decorate?.(row, file);
  return row;
}

let previousIncoming;
let previousOutgoing;

function sameFiles(previous, files) {
  return previous?.length === files.length && previous.every((file, index) => {
    const next = files[index];
    return file.id === next.id && file.name === next.name && file.size === next.size && file.target === next.target;
  });
}

export function render(state, onRemove, decorate) {
  const incoming = desktop ? state.received : state.files;
  if (!sameFiles(previousIncoming, incoming)) {
    previousIncoming = incoming;
    $('received').replaceChildren(...incoming.map(file => fileRow(file, null, decorate)));
    $('empty').hidden = incoming.length > 0;
    document.body.classList.toggle('has-files', incoming.length > 0);
  }
  if (desktop && !sameFiles(previousOutgoing, state.files)) {
    previousOutgoing = state.files;
    $('sent').replaceChildren(...state.files.map(file => fileRow(file, onRemove, decorate)));
  }
}

export function renderDownloads(transfers = []) {
  const list = $('downloads');
  if (list.hidden && !transfers.length) return;
  list.hidden = !transfers.length;
  list.replaceChildren(...transfers.map(({ name, size, bytes, seconds }) => {
    const row = $('download-progress').content.firstElementChild.cloneNode(true);
    row.querySelector('b').textContent = name;
    row.querySelector('small').textContent = transferMetrics(bytes, size - bytes, seconds) || 'Starting…';
    const bar = row.querySelector('progress');
    bar.setAttribute('aria-label', `Sending ${name} to phone`);
    bar.value = size ? bytes / size : 0;
    return row;
  }));
}

