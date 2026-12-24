import { previewKind } from './content.js';
import { $ } from './view.js';

let activeId;

export function addPreview(row, file) {
  const kind = previewKind(file.name);
  if (!kind) return;
  const button = document.createElement('button');
  button.textContent = 'Preview';
  button.className = 'file-preview';
  button.setAttribute('aria-label', 'Preview: ' + file.name);
  button.onclick = () => showPreview(file, kind);
  row.lastElementChild.before(button);
}

export function closeRevokedPreview(files) {
  if (activeId && !files?.some(file => file.id === activeId)) $('preview-dialog').close();
}

function showPreview(file, kind) {
  const dialog = $('preview-dialog');
  const media = document.createElement(kind);
  if (kind === 'video') {
    media.controls = true;
    media.playsInline = true;
    media.preload = 'metadata';
    media.setAttribute('aria-label', file.name);
  } else {
    media.alt = file.name;
  }
  media.onerror = () => {
    media.hidden = true;
    $('preview-error').textContent = 'This file is no longer available or cannot be previewed by this browser.';
  };
  dialog.onclose = () => {
    if (dialog.open) return;
    activeId = null;
    media.onerror = null;
    media.removeAttribute('src');
    if (kind === 'video') media.load();
    media.remove();
    dialog.onclose = null;
  };
  activeId = file.id;
  $('preview-title').textContent = file.name;
  $('preview-error').textContent = '';
  $('preview-media').replaceChildren(media);
  dialog.showModal();
  media.src = 'preview/' + encodeURIComponent(file.id);
}
