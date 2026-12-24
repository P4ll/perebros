import { measureSpeed } from './api.js';
import { $, formatRate, renderSpeedTraffic } from './view.js';

async function testDirection(total, direction, label, signal) {
  signal.throwIfAborted();
  const bar = $('speed-progress');
  $('speed-status').textContent = `Testing ${label.toLowerCase()}…`;
  bar.setAttribute('aria-label', `${label} test progress`);
  bar.value = 0;
  const rate = await measureSpeed(total, direction, signal, fraction => { bar.value = fraction; });
  signal.throwIfAborted();
  $(`speed-${direction}`).textContent = formatRate(rate);
}

export function setupSpeedTest(isConnected) {
  const size = $('speed-size');
  const start = $('speed-start');
  const stop = $('speed-stop');
  const bar = $('speed-progress');
  const status = $('speed-status');
  let run;

  function updateControls() {
    start.disabled = !isConnected() || Boolean(run);
    size.disabled = Boolean(run);
    stop.disabled = !run || run.signal.aborted;
  }

  size.onchange = () => renderSpeedTraffic(Number(size.value));
  size.onchange();
  start.onclick = async () => {
    if (!isConnected() || run) return;
    const total = Number(size.value);
    run = new AbortController();
    const { signal } = run;
    updateControls();
    $('speed-download').textContent = '—';
    $('speed-upload').textContent = '—';
    bar.hidden = false;
    try {
      await testDirection(total, 'download', 'Mac to phone', signal);
      await testDirection(total, 'upload', 'Phone to Mac', signal);
      status.textContent = 'Speed test complete.';
    } catch {
      status.textContent = signal.aborted ? signal.reason : 'Speed test failed. Check the connection and try again.';
    } finally {
      run = null;
      bar.hidden = true;
      updateControls();
    }
  };
  stop.onclick = () => {
    run?.abort('Speed test stopped.');
    updateControls();
  };

  return () => {
    if (!isConnected()) run?.abort('Speed test stopped because the Mac disconnected.');
    updateControls();
  };
}
