import { post, request } from './api.js';
import { fitsTextLimit, httpLink } from './content.js';
import { setupHistory, updateHistory } from './history.js';
import { addPreview, closeRevokedPreview } from './preview.js';
import { currentRecipient, markRecipient, selectedTarget, setupRecipients, updateRecipients } from './recipients.js';
import { $, desktop } from './view.js';

let lastMessages = [];
let draftTarget;
let draftRevision = 0;
let sending = false;

function updateSend() {
  const send = $('text-send');
  const recipient = currentRecipient();
  const label = recipient ? 'Send to ' + (desktop && !recipient.id ? 'public share' : recipient.name) : 'Send text';
  if (send.textContent !== label) send.textContent = label;
  send.disabled = sending || !recipient || !$('text-draft').value;
}

function action(label, click) {
  const button = document.createElement('button');
  button.textContent = label;
  button.onclick = click;
  return button;
}

export function decorateFile(row, file) {
  if (desktop) markRecipient(row.querySelector('small'), file.target);
  addPreview(row, file);
}

function draftChanged() {
  draftRevision++;
  if (!$('text-draft').value) draftTarget = undefined;
  else draftTarget ??= selectedTarget();
  updateSend();
}

async function pasteText() {
  const draft = $('text-draft');
  const status = $('text-status');
  const revision = draftRevision;
  const target = currentRecipient();
  draft.focus();
  try {
    const text = await navigator.clipboard.readText();
    if (draftRevision !== revision || currentRecipient() !== target) {
      status.textContent = 'The draft or recipient changed. Paste again when ready.';
      return;
    }
    if (!text) {
      status.textContent = 'The clipboard has no text.';
      return;
    }
    draft.setRangeText(text, draft.selectionStart, draft.selectionEnd, 'end');
    draftChanged();
    status.textContent = 'Pasted. Review before sending.';
  } catch {
    status.textContent = 'Use your device’s Paste command in the text box.';
  }
}

async function sendText(event) {
  event.preventDefault();
  const to = currentRecipient();
  const draft = $('text-draft');
  const status = $('text-status');
  const text = draft.value;
  if (sending || !to || !text) return;
  if (!fitsTextLimit(text)) {
    status.textContent = 'Text can be at most 65,536 UTF-8 bytes.';
    return;
  }
  const destination = to.id || !desktop ? to.name : 'the public share';
  if (draftTarget !== undefined && draftTarget !== to.id) {
    if (!confirm(`The recipient changed. Send this draft to ${destination}?`)) return;
  }
  const revision = draftRevision;
  sending = true;
  updateSend();
  status.textContent = 'Sending…';
  try {
    await post('text', to.id, text);
    if (draftRevision === revision) {
      draft.value = '';
      draftChanged();
    }
    status.textContent = `Sent to ${destination}.`;
  } catch {
    status.textContent = 'Could not send this text. Check your connection and recipient.';
  } finally {
    sending = false;
    updateSend();
  }
}

async function copyText(text) {
  try {
    await navigator.clipboard.writeText(text);
    $('text-status').textContent = 'Copied.';
  } catch {
    const dialog = $('copy-dialog');
    const field = $('copy-text');
    if (!dialog.open) dialog.showModal();
    field.value = text;
    field.focus();
    field.select();
  }
}

async function removeMessage(id) {
  try {
    await request('text/' + encodeURIComponent(id), 'DELETE');
  } catch {
    $('text-status').textContent = 'Could not remove this message.';
  }
}

function messageActions(message) {
  const actions = document.createElement('span');
  actions.className = 'extra-actions';
  actions.append(action('Copy', () => copyText(message.text)));
  const url = httpLink(message.text);
  if (url) {
    const link = document.createElement('a');
    link.href = url;
    link.target = '_blank';
    link.rel = 'noopener noreferrer';
    link.textContent = 'Open';
    actions.append(link);
  }
  if (desktop) actions.append(action('Remove', () => removeMessage(message.id)));
  return actions;
}

function messageRow(message) {
  const row = document.createElement('li');
  const content = document.createElement('div');
  const from = document.createElement('small');
  from.dir = 'auto';
  from.textContent = message.from;
  if (desktop && message.target) markRecipient(from, message.target);
  const text = document.createElement('p');
  text.className = 'message-text';
  text.dir = 'auto';
  text.textContent = message.text;
  content.append(from, text, messageActions(message));
  row.append(content);
  return row;
}

function renderMessages(messages) {
  if (messages.length === lastMessages.length && messages.every(({ id }, i) => id === lastMessages[i].id)) return;
  lastMessages = messages;
  $('messages').replaceChildren(...messages.map(messageRow));
  $('text-empty').hidden = messages.length > 0;
}

export function updateExtras(state) {
  const connected = Boolean(state);
  updateRecipients(connected);
  closeRevokedPreview(state?.files);
  updateHistory(connected);
  if (state) renderMessages(state.messages ?? []);
}

export function setupExtras(updateChoose) {
  setupRecipients(() => {
    updateSend();
    updateChoose();
  });
  setupHistory();
  $('text-form').onsubmit = sendText;
  $('text-draft').oninput = draftChanged;
  $('text-paste').onclick = pasteText;
  $('copy-dialog').onclose = () => { $('copy-text').value = ''; };
}
