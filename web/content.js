const MAX_TEXT = 65_536;
const encoder = new TextEncoder();

export function fitsTextLimit(text) {
  return text.length > 0 && text.length <= MAX_TEXT && encoder.encode(text).byteLength <= MAX_TEXT;
}

export function httpLink(text) {
  const value = text.trim();
  if (!/^https?:\/\//i.test(value) || /[\u0000-\u0020\u007f]/.test(value)) return null;
  try {
    const url = new URL(value);
    return url.username || url.password ? null : url.href;
  } catch {
    return null;
  }
}

export function previewKind(name) {
  const dot = name.lastIndexOf('.');
  if (dot <= 0) return null;
  const ext = name.slice(dot + 1).toLowerCase();
  if (/^(png|jpe?g|gif|webp|avif|bmp)$/.test(ext)) return 'img';
  if (/^(mp4|m4v|mov|webm|ogv)$/.test(ext)) return 'video';
  return null;
}
