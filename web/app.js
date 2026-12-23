import { request, sendBatch, subscribe } from './api.js';
import { $, desktop, fileRow, render, showError, statusLabel } from './view.js';

let uploading = false;
let stopped = false;

async function revoke(file) {
  try {
    await request('files/' + file.id, 'DELETE');
  } catch {
    showError('Не удалось убрать файл: ' + file.name);
  }
}

const events = subscribe(state => {
  statusLabel(desktop ? 'Сервер запущен' : 'Mac на связи', 'online');
  render(state, revoke);
}, () => {
  if (!stopped) statusLabel('Нет связи с Mac', 'offline');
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
      label.textContent = files.length === 1 ? files[0].name : `Обработано: ${done} из ${files.length}`;
      bar.value = percent;
    },
    sent(item) {
      if (!desktop) $('sent').prepend(fileRow(item));
    },
    failed(file) {
      showError(`Не удалось отправить «${file.name}». Проверьте связь и свободное место на Mac.`);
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
      $('choose').onclick = () => request('choose', 'POST').catch(() => showError('Не удалось открыть выбор файлов.'));
    }
    $('copy').onclick = async () => {
      try {
        await navigator.clipboard.writeText(url);
        $('copy').querySelector('span').textContent = 'Ссылка скопирована';
        setTimeout(() => $('copy').querySelector('span').textContent = 'Скопировать ссылку', 1800);
      } catch {
        prompt('Ссылка для телефона', url);
      }
    };
  }).catch(() => showError('Не удалось получить QR-код. Перезагрузите страницу.'));
  $('folder-btn').onclick = () => request('folder', 'POST').catch(() => showError('Не удалось открыть папку «Загрузки / Переброс».'));
  $('stop').onclick = async () => {
    if (!confirm('Остановить сервер? Ссылка и файлы для скачивания станут недоступны. Полученные файлы останутся в Загрузках.')) return;
    try {
      await request('stop', 'POST');
      stopped = true;
      events.close();
      statusLabel('Сервер остановлен', '');
      document.querySelector('main').hidden = true;
      $('stop').hidden = true;
    } catch {
      showError('Нет связи с сервером.');
    }
  };
} else {
  $('out-title').textContent = 'На компьютер';
  $('in-title').textContent = 'С компьютера';
  $('empty').querySelector('span').textContent = 'Здесь появятся файлы с Mac';
}
