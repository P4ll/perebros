use crate::domain::SharedFile;
use std::io;
use std::os::unix::fs::FileExt;
use std::path::Path;

pub(super) fn kind(file: &SharedFile) -> io::Result<Option<&'static str>> {
    let Some(ext) = Path::new(&file.info.name)
        .extension()
        .and_then(|ext| ext.to_str())
    else {
        return Ok(None);
    };
    let mut head = [0; 16];
    type Signature = fn(&[u8]) -> bool;
    let supported: (&str, Signature) = match ext.to_ascii_lowercase().as_str() {
        "png" => ("image/png", png),
        "jpg" | "jpeg" => ("image/jpeg", jpeg),
        "gif" => ("image/gif", gif),
        "webp" => ("image/webp", webp),
        "avif" => ("image/avif", avif),
        "bmp" => ("image/bmp", bmp),
        "mp4" | "m4v" => ("video/mp4", mp4),
        "mov" => ("video/quicktime", quicktime),
        "webm" => ("video/webm", webm),
        "ogv" => ("video/ogg", ogg),
        _ => return Ok(None),
    };
    let length = file.info.size.min(head.len() as u64) as usize;
    file.file.read_exact_at(&mut head[..length], 0)?;
    Ok(supported.1(&head[..length]).then_some(supported.0))
}

fn png(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x89PNG\r\n\x1a\n")
}

fn jpeg(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\xff\xd8\xff")
}

fn gif(bytes: &[u8]) -> bool {
    bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")
}

fn webp(bytes: &[u8]) -> bool {
    bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP")
}

fn avif(bytes: &[u8]) -> bool {
    matches!(bytes.get(4..12), Some(b"ftypavif" | b"ftypavis"))
}

fn bmp(bytes: &[u8]) -> bool {
    bytes.starts_with(b"BM") && bytes.get(6..10) == Some(&[0; 4])
}

fn mp4(bytes: &[u8]) -> bool {
    matches!(
        bytes.get(4..12),
        Some(b"ftypisom" | b"ftypiso2" | b"ftypmp41" | b"ftypmp42" | b"ftypavc1" | b"ftypM4V ")
    )
}

fn quicktime(bytes: &[u8]) -> bool {
    matches!(bytes.get(4..12), Some(b"ftypqt  "))
}

fn webm(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x1a\x45\xdf\xa3")
}

fn ogg(bytes: &[u8]) -> bool {
    bytes.starts_with(b"OggS\0")
}
