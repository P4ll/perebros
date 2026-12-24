use serde::Serialize;
use std::borrow::Cow;
use std::collections::VecDeque;
use std::fs::File;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::SystemTime;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Peer {
    Desktop,
    Phone,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Audience<'a> {
    Desktop,
    Browser,
    Device(&'a str),
}

impl Audience<'_> {
    pub fn sees(self, target: Option<&str>) -> bool {
        match (self, target) {
            (_, None) | (Self::Desktop, _) => true,
            (Self::Device(id), Some(target)) => id == target,
            (Self::Browser, Some(_)) => false,
        }
    }
}

#[derive(PartialEq, Eq)]
pub enum DownloadPeer<'a> {
    Address(IpAddr),
    Device(Cow<'a, str>),
}

impl DownloadPeer<'_> {
    fn to_owned(&self) -> DownloadPeer<'static> {
        match self {
            Self::Address(ip) => DownloadPeer::Address(*ip),
            Self::Device(id) => DownloadPeer::Device(Cow::Owned(id.to_string())),
        }
    }
}

#[derive(Serialize)]
pub struct FileInfo {
    pub name: String,
    pub size: u64,
}

#[derive(Serialize)]
pub struct SharedFile {
    pub id: String,
    #[serde(flatten)]
    pub info: FileInfo,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(skip)]
    pub file: File,
    #[serde(skip)]
    pub modified: Option<SystemTime>,
    #[serde(skip)]
    resume: Mutex<VecDeque<(DownloadPeer<'static>, u64)>>,
}

impl SharedFile {
    pub fn new(info: FileInfo, file: File, modified: Option<SystemTime>) -> Self {
        Self {
            id: secret(),
            info,
            target: None,
            file,
            modified,
            resume: Mutex::default(),
        }
    }

    pub fn can_resume(&self, client: &DownloadPeer<'_>, offset: u64) -> bool {
        self.resume
            .lock()
            .unwrap()
            .iter()
            .any(|(peer, bytes)| peer == client && *bytes >= offset)
    }

    pub fn download_ended(&self, client: &DownloadPeer<'_>, offset: u64, complete: bool) {
        if !complete && offset == 0 {
            return;
        }
        let mut resume = self.resume.lock().unwrap();
        let previous = resume
            .iter()
            .position(|(peer, _)| peer == client)
            .and_then(|position| resume.remove(position));
        if !complete {
            // A retry can overlap the old prefix; keep the largest observed prefix.
            let (peer, end) = previous
                .map(|(peer, bytes)| (peer, bytes.max(offset)))
                .unwrap_or_else(|| (client.to_owned(), offset));
            resume.truncate(15);
            resume.push_front((peer, end));
        }
    }
}

pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut result = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        result.push(DIGITS[(byte >> 4) as usize].into());
        result.push(DIGITS[(byte & 0x0f) as usize].into());
    }
    result
}

pub fn lower_hex(value: &str, size: usize) -> bool {
    value.len() == size
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn secret() -> String {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).expect("system random number generator");
    format!("{:032x}", u128::from_ne_bytes(bytes))
}

#[derive(PartialEq, Eq)]
pub struct UploadName(String);

impl UploadName {
    pub fn parse(name: std::borrow::Cow<'_, str>) -> Option<Self> {
        if matches!(&*name, "" | "." | "..")
            || name
                .chars()
                .any(|c| c.is_control() || matches!(c, '/' | '\\' | ':'))
        {
            return None;
        }
        Some(Self(if name.starts_with('.') {
            format!("_{name}")
        } else {
            name.into_owned()
        }))
    }

    pub fn into_string(self) -> String {
        self.0
    }
}
