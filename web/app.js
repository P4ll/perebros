import { request, sendBatch, subscribe } from './api.js';
import { $, desktop, fileRow, render, showError, statusLabel } from './view.js';

let uploading = false;
let stopped = false;

async function revoke(file) {
  try {
    await request('files/' + file.id, 'DELETE');
  } catch {
    showError('Could not stop sharing ' + file.name);
  }
}

const events = subscribe(state => {
  statusLabel(desktop ? 'Sharing is on' : 'Connected to Mac', 'online');
  render(state, revoke);
}, () => {
  if (!stopped) statusLabel('Disconnected from Mac', 'offline');
});

async function upload(files) {
  if (!files.length || uploading || stopped) return;
  uploading = true;
  $('choose').disabled = true;
  $('progress').hidden = false;
  $('errors').textContent = '';
  const bar = $('progress').querySelector('progress');
  const label = $('progress').querySelector('div');
  await sendBatch(files, {
    progress(done, percent) {
      label.textContent = files.length === 1 ? files[0].name : `${done} of ${files.length} files processed`;
      bar.value = percent;
    },
    sent(item) {
      if (!desktop) $('sent').prepend(fileRow(item));
    },
    failed(file) {
      showError(`Could not send “${file.name}”. Check your connection and the free space on your Mac.`);
    },
  });
  $('progress').hidden = true;
  $('choose').disabled = false;
  uploading = false;
}

$('choose').onclick = () => $('picker').click();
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

if (desktop) {
  document.body.classList.add('desktop-mode');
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
  request('pair').then(({ url, qr, native }) => {
    $('qr').src = 'data:image/svg+xml,' + encodeURIComponent(qr);
    if (native) {
      $('choose').onclick = () => request('choose', 'POST').catch(() => showError('Could not open the file picker.'));
    }
    $('copy').onclick = async () => {
      try {
        await navigator.clipboard.writeText(url);
        $('copy').querySelector('span').textContent = 'Link copied';
        setTimeout(() => $('copy').querySelector('span').textContent = 'Copy link', 1800);
      } catch {
        prompt('Link for your phone', url);
      }
    };
  }).catch(() => showError('Could not load the QR code. Reload the page.'));
  $('folder-btn').onclick = () => request('folder', 'POST').catch(() => showError('Could not open Downloads/Perebros.'));
  $('stop').onclick = async () => {
    if (!confirm('Quit Perebros? The link will stop working. Files you received will stay in Downloads/Perebros.')) return;
    try {
      await request('stop', 'POST');
      stopped = true;
      events.close();
      statusLabel('Sharing stopped', '');
      document.querySelector('main').hidden = true;
      $('stop').hidden = true;
    } catch {
      showError('Could not reach Perebros.');
    }
  };
} else {
  $('out-title').textContent = 'To Mac';
  $('in-title').textContent = 'From Mac';
  $('empty').querySelector('span').textContent = 'Files from your Mac will appear here';
}
