import { post, request, sendBatch, subscribe } from './api.js';
import { decorateFile, setupExtras, updateExtras } from './extras.js';
import { nativePicker, setupPairing, updatePairing } from './pairing.js';
import { currentRecipient } from './recipients.js';
import { setupSpeedTest } from './speed.js';
import {
  $, beginUpload, chooseFile, desktop, render, renderDesktopConnection, renderDownloads,
  showError, showPhone, showStopped, statusLabel,
} from './view.js';

let uploading = false;
let stopped = false;

async function revoke(file) {
  try {
    await request('files/' + file.id, 'DELETE');
  } catch {
    showError('Could not stop sharing ' + file.name);
  }
}

function canChoose() {
  return !uploading && !stopped && Boolean(currentRecipient());
}

function updateChoose() {
  $('choose').disabled = !canChoose();
}

async function upload(files, recipient) {
  if (!files.length || stopped) return;
  if (!recipient || recipient !== currentRecipient()) {
    showError('The recipient changed before sending. Choose your recipient and try again.');
    return;
  }
  if (!canChoose()) return;
  uploading = true;
  updateChoose();
  const feedback = beginUpload(files);
  try {
    await sendBatch(files, feedback, recipient.id);
  } finally {
    $('progress').hidden = true;
    uploading = false;
    updateChoose();
  }
}

function setupUploads() {
  let pickerRecipient;
  $('choose').onclick = () => {
    if (!canChoose()) return;
    const recipient = currentRecipient();
    if (desktop && nativePicker) {
      post('choose', recipient.id).catch(() => showError('Could not open the file picker. Check your recipient and try again.'));
    } else {
      pickerRecipient = recipient;
      chooseFile();
    }
  };
  $('picker').onchange = event => {
    upload(Array.from(event.target.files), pickerRecipient);
    pickerRecipient = null;
    event.target.value = '';
  };
  $('picker').oncancel = () => { pickerRecipient = null; };
  window.onbeforeunload = event => {
    if (uploading) {
      event.preventDefault();
      event.returnValue = true;
    }
  };
}

function setupDrop() {
  let dropRecipient;
  document.ondragover = event => {
    event.preventDefault();
    if (!event.dataTransfer.types.includes('Files')) return;
    dropRecipient ??= currentRecipient() ?? false;
    $('drop').classList.add('drag');
  };
  document.ondragleave = event => {
    if (!event.relatedTarget) {
      dropRecipient = undefined;
      $('drop').classList.remove('drag');
    }
  };
  document.ondrop = event => {
    event.preventDefault();
    if (!event.dataTransfer.types.includes('Files')) return;
    $('drop').classList.remove('drag');
    upload(Array.from(event.dataTransfer.files), dropRecipient);
    dropRecipient = undefined;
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
    updateExtras(null);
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
  let phoneConnected = false;
  showPhone();
  const updateSpeedTest = setupSpeedTest(() => phoneConnected);
  return state => {
    phoneConnected = Boolean(state);
    updateSpeedTest();
    statusLabel(phoneConnected ? 'Connected to Mac' : 'Disconnected. Rescan the current Mac QR if needed.', phoneConnected ? 'online' : 'offline');
  };
}

setupExtras(updateChoose);
setupUploads();
const connection = desktop ? setupDesktop() : setupPhone();
const events = subscribe(state => {
  render(state, revoke, decorateFile);
  connection(state);
  updateExtras(state);
}, () => {
  if (stopped) return;
  connection(null);
  updateExtras(null);
});
