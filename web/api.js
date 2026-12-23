const headers = { 'X-Transfer': '1' };

export async function request(path, method = 'GET') {
  const response = await fetch(path, { method, headers });
  if (!response.ok) throw new Error('Запрос не выполнен');
  if (response.status !== 204) return response.json();
}

export function subscribe(onState, onError) {
  const events = new EventSource('events');
  events.onmessage = event => onState(JSON.parse(event.data));
  events.onerror = onError;
  return events;
}

function sendFile(file, onProgress) {
  return new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    xhr.open('POST', 'upload');
    xhr.setRequestHeader('X-Transfer', '1');
    xhr.setRequestHeader('X-Filename', encodeURIComponent(file.name));
    xhr.responseType = 'json';
    xhr.upload.onprogress = event => onProgress(event.loaded);
    xhr.onload = () => xhr.status === 200 ? resolve(xhr.response) : reject();
    xhr.onerror = xhr.onabort = reject;
    xhr.send(file);
  });
}

export async function sendBatch(files, { progress, sent, failed }) {
  const total = files.reduce((sum, file) => sum + file.size, 0);
  let next = 0;
  let done = 0;
  let loaded = 0;
  function update() {
    progress(done, 100 * (total ? loaded / total : done / files.length));
  }
  async function worker() {
    while (next < files.length) {
      const file = files[next++];
      let previous = 0;
      try {
        const item = await sendFile(file, bytes => {
          loaded += bytes - previous;
          previous = bytes;
          update();
        });
        loaded += file.size - previous;
        sent(item);
      } catch {
        failed(file);
      }
      done++;
      update();
    }
  }
  update();
  // Leave browser connections free for events and downloads.
  await Promise.all(Array.from({ length: Math.min(files.length, 4) }, worker));
}
