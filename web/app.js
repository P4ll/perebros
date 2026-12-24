import { request, sendBatch, subscribe } from './api.js';
import { setupPairing, updatePairing } from './pairing.js';
import { setupSpeedTest } from './speed.js';
import {
  $, beginUpload, chooseFile, desktop, render, renderDesktopConnection, renderDownloads,
  showError, showPhone, showStopped, statusLabel,
} from './view.js';

let uploading = false;
let stopped = false;
let phoneConnected = false;

async function revoke(file) {
  try {
    await request('files/' + file.id, 'DELETE');
  } catch {
    showError('Could not stop sharing ' + file.name);
  }
}

function canChoose() {
  return !uploading && (desktop || phoneConnected);
}

function updateChoose() {
  $('choose').disabled = !canChoose();
}

async function upload(files) {
  if (!files.length || stopped || !canChoose()) return;
  uploading = true;
  updateChoose();
  const feedback = beginUpload(files);
  try {
    await sendBatch(files, feedback);
  } finally {
    $('progress').hidden = true;
    uploading = false;
    updateChoose();
  }
}

function setupUploads() {
  $('choose').onclick = chooseFile;
  updateChoose();
  $('picker').onchange = event => {
    upload(Array.from(event.target.files));
    event.target.value = '';
  };
  window.onbeforeunload = event => {
    if (uploading) {
      event.preventDefault();
      event.returnValue = true;
    }
  };
}

function setupDrop() {
  document.ondragover = event => {
    event.preventDefault();
    $('drop').classList.add('drag');
  };
  document.ondragleave = event => {
    if (!event.relatedTarget) $('drop').classList.remove('drag');
  };
  document.ondrop = event => {
    event.preventDefault();
    $('drop').classList.remove('drag');
    upload(Array.from(event.dataTransfer.files));
  };
}

function desktopConnection(state) {
  const online = state?.online === true;
  updatePairing(state?.network ?? null, online);
  renderDesktopConnection(state, online);
  renderDownloads(state?.transfers);
}

async function stopSharing() {
  if (!confirm('Quit Perebros? The link will stop working. Files you received will stay in Downloads/Perebros.')) return;
  try {
    await request('stop', 'POST');
    stopped = true;
    events.close();
    desktopConnection(null);
    showStopped();
  } catch {
    showError('Could not reach Perebros.');
  }
}

function setupDesktop() {
  document.body.classList.add('desktop-mode');
  setupDrop();
  setupPairing();
  $('folder-btn').onclick = () => request('folder', 'POST').catch(() => showError('Could not open Downloads/Perebros.'));
  $('stop').onclick = stopSharing;
  return desktopConnection;
}

function setupPhone() {
  showPhone();
  const updateSpeedTest = setupSpeedTest(() => phoneConnected);
  return state => {
    phoneConnected = Boolean(state);
    updateSpeedTest();
    statusLabel(phoneConnected ? 'Connected to Mac' : 'Disconnected. Rescan the current Mac QR if needed.', phoneConnected ? 'online' : 'offline');
    updateChoose();
  };
}

setupUploads();
const connection = desktop ? setupDesktop() : setupPhone();
const events = subscribe(state => {
  render(state, revoke);
  connection(state);
}, () => {
  if (!stopped) connection(null);
});
