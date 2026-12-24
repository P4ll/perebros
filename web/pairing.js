import { request } from './api.js';
import { $, chooseFile, displayQr, showError } from './view.js';

let revision = null;
let online = false;
let openAndroid;
let pairUrl = null;
let pairRequest;
let inviteRequest;
let inviteTimer;
let inviteExpires = 0;
let androidBusy = false;

function chooseNativeFile() {
  return request('choose', 'POST').catch(() => showError('Could not open the file picker.'));
}

async function refreshPair() {
  pairRequest?.abort();
  pairUrl = null;
  displayQr('qr', null);
  $('copy').hidden = true;
  $('pair-retry').hidden = true;
  const status = $('pair-status');
  status.textContent = '';
  if (revision === null) return;

  const controller = new AbortController();
  pairRequest = controller;
  if (online) status.textContent = 'Updating browser link…';
  try {
    const { url, qr, native } = await request('pair', 'GET', controller.signal);
    if (controller.signal.aborted) return;
    $('choose').onclick = native ? chooseNativeFile : chooseFile;
    if (!online) return;
    if (!url || !qr) throw new Error('No browser link');
    pairUrl = url;
    displayQr('qr', qr);
    $('copy').hidden = false;
    status.textContent = '';
  } catch {
    if (controller.signal.aborted || !online) return;
    status.textContent = 'The browser link is not available yet.';
    $('pair-retry').hidden = false;
  } finally {
    if (pairRequest === controller) pairRequest = null;
  }
}

async function copyLink() {
  const url = pairUrl;
  if (!url) return;
  try {
    await navigator.clipboard.writeText(url);
    if (pairUrl === url) $('pair-status').textContent = 'Link copied.';
  } catch {
    if (pairUrl === url) prompt('Link for your phone', url);
  }
}

function clearInvite() {
  inviteRequest?.abort();
  clearTimeout(inviteTimer);
  inviteExpires = 0;
  displayQr('android-qr', null);
  $('android-pair').textContent = 'Show Android pairing QR';
}

function expireInvite() {
  if (!inviteExpires || Date.now() < inviteExpires) return;
  clearInvite();
  $('android-status').textContent = 'This code expired. Show a new code to pair.';
}

function updateAndroidButtons() {
  $('android-pair').disabled = androidBusy || !online;
  $('android-forget').disabled = androidBusy;
}

async function createInvite() {
  if (androidBusy || !online) return;
  clearInvite();
  const controller = new AbortController();
  inviteRequest = controller;
  const expires = Date.now() + 120_000;
  androidBusy = true;
  updateAndroidButtons();
  const status = $('android-status');
  status.textContent = 'Creating pairing code…';
  try {
    const { qr } = await request('android', 'POST', controller.signal);
    if (controller.signal.aborted) return;
    if (!qr) throw new Error('No Android pairing code');
    inviteExpires = expires;
    if (Date.now() >= inviteExpires) {
      expireInvite();
      return;
    }
    displayQr('android-qr', qr);
    $('android-pair').textContent = 'Show a new code';
    inviteTimer = setTimeout(expireInvite, inviteExpires - Date.now());
    status.textContent = 'Single use. Expires in two minutes. Keep it private.';
  } catch {
    if (!controller.signal.aborted) status.textContent = 'Could not create an Android pairing code.';
  } finally {
    inviteRequest = null;
    androidBusy = false;
    updateAndroidButtons();
  }
}

async function forgetDevices() {
  if (androidBusy || !confirm('Forget all trusted Android devices? They’ll need to pair again.')) return;
  clearInvite();
  androidBusy = true;
  updateAndroidButtons();
  const status = $('android-status');
  status.textContent = 'Forgetting devices…';
  try {
    await request('android', 'DELETE');
    status.textContent = 'All trusted Android devices were forgotten.';
  } catch {
    status.textContent = 'Could not forget trusted Android devices.';
  } finally {
    androidBusy = false;
    updateAndroidButtons();
  }
}

function updatePanel() {
  $('browser-pair').hidden = $('android-panel').open && online;
}

export function updatePairing(nextRevision, nextOnline) {
  if (nextRevision === revision && nextOnline === online) return;
  if (inviteExpires || inviteRequest) {
    clearInvite();
    $('android-status').textContent = 'Connection changed. Show a new pairing code when ready.';
  }
  revision = nextRevision;
  online = nextOnline;
  refreshPair();
  updateAndroidButtons();
  if (openAndroid && online) {
    openAndroid = false;
    history.replaceState(null, '', location.pathname);
    $('android-panel').open = true;
    $('android-pair').click();
  }
  updatePanel();
}

export function setupPairing() {
  openAndroid = location.hash === '#android';
  $('android-panel').ontoggle = updatePanel;
  $('pair-retry').onclick = refreshPair;
  $('copy').onclick = copyLink;
  document.addEventListener('visibilitychange', expireInvite);
  $('android-pair').onclick = createInvite;
  $('android-forget').onclick = forgetDevices;
}
