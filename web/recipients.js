import { request } from './api.js';
import { $, desktop } from './view.js';

let devices = new Map();
let connected = false;
let recipient = null;
let onRecipientChange;
let refreshTimer;
let refreshController;
let refreshAgain = false;

// Pickers, drops and clipboard reads retain this identity until they complete.
export const currentRecipient = () => recipient;
export const selectedTarget = () => desktop ? $('target').value : '';

function recipientHint(id, name) {
  if (!id) return 'Public: anyone with the browser link or a paired device can receive this.';
  if (!name) return 'That Android device is unavailable. Choose a recipient to send.';
  return `Only ${name} can receive this via the paired Android app.`;
}

function syncRecipient() {
  const id = selectedTarget();
  const name = id ? devices.get(id) : desktop ? 'Public share' : 'Mac';
  if (!connected || !name) recipient = null;
  else if (!recipient || recipient.id !== id || recipient.name !== name) recipient = { id, name };
  if (desktop) {
    const help = $('target-help');
    const hint = recipientHint(id, name);
    if (help.textContent !== hint) help.textContent = hint;
  }
  onRecipientChange();
}

function labelRecipient(label) {
  const id = label.dataset.recipient;
  label.textContent = ' · To ' + (id ? (devices.get(id) ?? 'Android device ' + id.slice(0, 6)) : 'public share');
}

export function markRecipient(parent, id) {
  const label = document.createElement('span');
  label.dataset.recipient = id ?? '';
  labelRecipient(label);
  parent.append(label);
}

function setDevices(list) {
  const next = new Map();
  for (const { id, name } of list) next.set(id, name);
  if (next.size === devices.size && list.every(({ id, name }) => devices.get(id) === name)) return;
  devices = next;
  const select = $('target');
  const selected = select.value;
  const options = [select.options[0]];
  for (const { id, name } of list) options.push(new Option(name, id));
  // Never let removal of the selected device switch the destination to public.
  if (selected && !devices.has(selected)) {
    const unavailable = new Option('Unavailable Android device', selected);
    unavailable.disabled = true;
    options.push(unavailable);
  }
  select.replaceChildren(...options);
  select.value = selected;
  document.querySelectorAll('[data-recipient]').forEach(labelRecipient);
  syncRecipient();
}

async function refreshDevices() {
  refreshTimer = null;
  refreshAgain = false;
  const controller = new AbortController();
  refreshController = controller;
  try {
    const { devices } = await request('devices', 'GET', controller.signal);
    if (!controller.signal.aborted) setDevices(devices);
  } catch {
    if (!controller.signal.aborted) setDevices([]);
  } finally {
    if (refreshController === controller) {
      refreshController = null;
      if (refreshAgain) queueDesktopRefresh();
    }
  }
}

function queueDesktopRefresh() {
  if (!desktop || !connected || refreshTimer) return;
  if (refreshController) refreshAgain = true;
  else refreshTimer = setTimeout(refreshDevices, 350);
}

export function updateRecipients(isConnected) {
  if (connected !== isConnected) {
    connected = isConnected;
    if (!connected) {
      clearTimeout(refreshTimer);
      refreshTimer = null;
      refreshController?.abort();
      refreshController = null;
    }
    syncRecipient();
  }
  queueDesktopRefresh();
}

export function setupRecipients(onChange) {
  onRecipientChange = onChange;
  $('target').onchange = syncRecipient;
  $('target').onfocus = queueDesktopRefresh;
  syncRecipient();
}
