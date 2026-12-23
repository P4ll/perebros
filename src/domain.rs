use serde::Serialize;
use std::fs::File;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Peer {
    Desktop,
    Phone,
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
    #[serde(skip)]
    pub file: File,
}

impl SharedFile {
    pub fn new(info: FileInfo, file: File) -> Self {
        Self {
            id: secret(),
            info,
            file,
        }
    }
}

pub fn secret() -> String {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).expect("system random number generator");
    format!("{:032x}", u128::from_ne_bytes(bytes))
}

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
