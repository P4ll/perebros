import { request } from './api.js';
import { $, desktop, formatSize } from './view.js';

let connected = false;
let historyRequest;

function historyRow(entry) {
  const row = $('entry').content.firstElementChild.cloneNode(true);
  row.querySelector('b').textContent = entry.name;
  const time = document.createElement('time');
  const date = new Date(entry.time * 1000);
  time.dateTime = date.toISOString();
  time.textContent = date.toLocaleString();
  const direction = entry.direction === 'sent' ? 'Sent' : 'Received';
  row.querySelector('small').append(`${direction} · ${formatSize(entry.size)} · `, time);
  return row;
}

async function refreshHistory() {
  if (historyRequest || !$('history').open || !connected) return;
  const status = $('history-status');
  const controller = new AbortController();
  historyRequest = controller;
  $('history-refresh').disabled = true;
  try {
    const { history } = await request('history', 'GET', controller.signal);
    if (controller.signal.aborted) return;
    $('history-list').replaceChildren(...history.map(historyRow));
    status.textContent = history.length ? '' : 'No completed file transfers yet.';
  } catch {
    if (!controller.signal.aborted) status.textContent = 'Could not load transfer history.';
  } finally {
    if (historyRequest === controller) {
      historyRequest = null;
      $('history-refresh').disabled = false;
    }
  }
}

export function updateHistory(isConnected) {
  if (connected === isConnected) return;
  connected = isConnected;
  $('history-refresh').disabled = !connected;
  if (!connected) {
    historyRequest?.abort();
    historyRequest = null;
  } else if (desktop) {
    refreshHistory();
  }
}

export function setupHistory() {
  $('history').ontoggle = refreshHistory;
  $('history-refresh').onclick = refreshHistory;
}
