const headers = { 'X-Transfer': '1' };

async function fetchTransfer(path, options, target) {
  const response = await fetch(path, {
    ...options,
    headers: target ? { ...headers, 'X-Target': target } : headers,
    cache: 'no-store',
  });
  if (!response.ok) throw new Error('Request failed');
  return response;
}

export async function request(path, method = 'GET', signal) {
  const response = await fetchTransfer(path, { method, signal });
  if (response.status !== 204) return response.json();
}

export async function post(path, target, body) {
  await fetchTransfer(path, { method: 'POST', body }, target);
}

const SPEED_CHUNK = 8_000_000;

export async function measureSpeed(total, direction, signal, progress) {
  const upload = direction === 'upload';
  const payload = upload ? new Uint8Array(Math.min(total, SPEED_CHUNK)) : null;
  const started = performance.now();
  for (let done = 0; done < total;) {
    signal.throwIfAborted();
    const size = Math.min(total - done, SPEED_CHUNK);
    if (upload) {
      const response = await fetchTransfer('speed', {
        method: 'POST',
        body: size === payload.length ? payload : payload.subarray(0, size),
        signal,
      });
      if (response.status !== 204) throw new Error('Unexpected speed test response');
    } else {
      const response = await fetchTransfer(`speed/${size}`, { signal });
      const reader = response.body.getReader();
      let received = 0;
      while (true) {
        const { value, done: end } = await reader.read();
        if (end) break;
        received += value.byteLength;
      }
      if (received !== size) throw new Error('Incomplete speed test response');
    }
    done += size;
    progress(done / total);
  }
  return total * 1000 / Math.max(1, performance.now() - started);
}

export function subscribe(onState, onError) {
  const events = new EventSource('events');
  events.onmessage = event => onState(JSON.parse(event.data));
  events.onerror = onError;
  return events;
}

function sendFile(file, onProgress, target) {
  return new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    xhr.open('POST', 'upload');
    xhr.setRequestHeader('X-Transfer', '1');
    xhr.setRequestHeader('X-Filename', encodeURIComponent(file.name));
    if (target) xhr.setRequestHeader('X-Target', target);
    xhr.responseType = 'json';
    xhr.upload.onprogress = event => onProgress(event.loaded);
    xhr.onload = () => xhr.status === 200 ? resolve(xhr.response) : reject();
    xhr.onerror = xhr.onabort = reject;
    xhr.send(file);
  });
}

export async function sendBatch(files, { progress, sent, failed }, target) {
  if (!files.length) return;
  const total = files.reduce((sum, file) => sum + file.size, 0);
  const started = performance.now();
  let next = 0;
  let done = 0;
  let processed = 0;
  let skipped = 0;
  function update() {
    progress({
      done,
      percent: 100 * (total ? processed / total : done / files.length),
      bytes: processed - skipped,
      remaining: total - processed,
      seconds: (performance.now() - started) / 1000,
    });
  }
  async function worker() {
    while (next < files.length) {
      const file = files[next++];
      let previous = 0;
      try {
        const item = await sendFile(file, bytes => {
          processed += bytes - previous;
          previous = bytes;
          update();
        }, target);
        sent(item);
      } catch {
        skipped += file.size - previous;
        failed(file);
      }
      processed += file.size - previous;
      done++;
      update();
    }
  }
  update();
  // Leave browser connections free for events and downloads.
  await Promise.all(Array.from({ length: Math.min(files.length, 4) }, worker));
}
