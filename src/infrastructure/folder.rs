use crate::domain::hex;
use ring::digest::{Context, SHA256};
use rustix::fs::{self, AtFlags, FileType, Mode, OFlags, RenameFlags};
use serde::Serialize;
use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::{self, Read, Seek};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

#[cfg(test)]
mod tests;

const SUPPORT_LIMIT: usize = 8_000_000;

pub struct Dir(File);

pub fn valid_name(name: &str) -> bool {
    let reserved = |prefix: &str| {
        name.get(..prefix.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(prefix))
    };
    !name.trim().is_empty()
        && name != "."
        && name != ".."
        && name.len() <= 255
        && !name
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\' | ':'))
        && !name.eq_ignore_ascii_case(".DS_Store")
        && !reserved(".perebros-sync-")
}

pub fn root(home: &Path, id: &str, create: bool) -> io::Result<Dir> {
    let mut current = Dir(File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(home)?);
    let id = CString::new(id).unwrap();
    for name in [c"Perebros", c"Sync", id.as_c_str()] {
        if create {
            match current.mkdir(name) {
                Ok(()) => (),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => (),
                Err(err) => return Err(err),
            }
        }
        current = current.child(name)?;
    }
    let marker = c".perebros-sync-enabled";
    if create {
        match current.open(marker, OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL) {
            Ok(file) => file.sync_all()?,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error),
        }
    }
    current.file(marker)?;
    Ok(current)
}

impl Dir {
    fn open(&self, name: &CStr, flags: OFlags) -> io::Result<File> {
        let flags = flags | OFlags::CLOEXEC | OFlags::NOFOLLOW;
        Ok(fs::openat(&self.0, name, flags, Mode::RUSR | Mode::WUSR)?.into())
    }

    fn child(&self, name: &CStr) -> io::Result<Self> {
        self.open(name, OFlags::RDONLY | OFlags::DIRECTORY)
            .map(Self)
    }

    pub fn descend(mut self, path: &[CString]) -> io::Result<Self> {
        for name in path {
            self = self.child(name)?;
        }
        Ok(self)
    }

    pub fn mkdir(&self, name: &CStr) -> io::Result<()> {
        Ok(fs::mkdirat(&self.0, name, Mode::RWXU)?)
    }

    fn kind(&self, name: &CStr) -> io::Result<FileType> {
        let stat = fs::statat(&self.0, name, AtFlags::SYMLINK_NOFOLLOW)?;
        Ok(FileType::from_raw_mode(stat.st_mode))
    }

    fn file(&self, name: &CStr) -> io::Result<File> {
        if self.kind(name)? != FileType::RegularFile {
            return Err(changed());
        }
        let file = self.open(name, OFlags::RDONLY | OFlags::NONBLOCK)?;
        let info = file.metadata()?;
        if !info.is_file() || info.nlink() != 1 {
            return Err(changed());
        }
        Ok(file)
    }

    pub fn verified_file(&self, name: &CStr, expected: &str) -> io::Result<(File, u64)> {
        let mut file = self.file(name)?;
        let (size, actual) = digest(&mut file)?;
        if actual != expected {
            return Err(changed());
        }
        Ok((file, size))
    }

    pub fn stage(self) -> io::Result<(Stage, File)> {
        let name = random_name(".perebros-sync-")?;
        let file = self.open(&name, OFlags::RDWR | OFlags::CREATE | OFlags::EXCL)?;
        Ok((Stage { parent: self, name }, file))
    }

    fn rename_new(&self, from: &CStr, to: &CStr) -> io::Result<()> {
        Ok(fs::renameat_with(
            &self.0,
            from,
            &self.0,
            to,
            RenameFlags::NOREPLACE,
        )?)
    }

    fn unlink(&self, name: &CStr) -> io::Result<()> {
        Ok(fs::unlinkat(&self.0, name, AtFlags::empty())?)
    }
}

pub struct Stage {
    parent: Dir,
    name: CString,
}

impl Stage {
    pub fn finish(
        self,
        mut file: File,
        name: &CStr,
        expected: (u64, String),
        prior: Option<&str>,
    ) -> io::Result<()> {
        if digest(&mut file)? != expected {
            return Err(changed());
        }
        file.sync_all()?;
        self.install(name, prior)
    }

    fn install(self, name: &CStr, prior: Option<&str>) -> io::Result<()> {
        let parent = &self.parent;
        let Some(prior) = prior else {
            return parent.rename_new(&self.name, name);
        };
        parent.verified_file(name, prior)?;
        let recovery = random_name("Perebros recovery ")?;
        // No portable conditional overwrite: hold the former file until the new one is published.
        parent.rename_new(name, &recovery)?;
        let matches_prior = || parent.verified_file(&recovery, prior).is_ok();
        if !matches_prior() {
            let _ = parent.rename_new(&recovery, name);
            return Err(changed());
        }
        if let Err(error) = parent.rename_new(&self.name, name) {
            let _ = parent.rename_new(&recovery, name);
            return Err(error);
        }
        if !matches_prior() {
            return Err(changed());
        }
        parent.unlink(&recovery)
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        let _ = self.parent.unlink(&self.name);
    }
}

fn random_name(prefix: &str) -> io::Result<CString> {
    let mut id = [0; 16];
    getrandom::fill(&mut id).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(CString::new(format!("{prefix}{}", hex(&id))).unwrap())
}

fn changed() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "sync entry changed")
}

fn digest(file: &mut File) -> io::Result<(u64, String)> {
    let before = file.metadata()?;
    let stamp = |m: std::fs::Metadata| {
        (
            m.len(),
            m.mtime(),
            m.mtime_nsec(),
            m.ctime(),
            m.ctime_nsec(),
            m.nlink(),
        )
    };
    if before.nlink() != 1 {
        return Err(changed());
    }
    file.rewind()?;
    let mut hash = Context::new(&SHA256);
    let mut buffer = [0; 64 * 1024];
    let mut size = 0;
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
        size += n as u64;
    }
    if size != before.len() || stamp(before) != stamp(file.metadata()?) {
        return Err(changed());
    }
    file.rewind()?;
    Ok((size, hex(hash.finish().as_ref())))
}

#[derive(Serialize)]
struct Entry<'a> {
    path: &'a str,
    #[serde(flatten)]
    file: Option<Content>,
}

#[derive(Serialize)]
struct Content {
    size: u64,
    hash: String,
}

pub fn manifest(root: &Dir) -> io::Result<Vec<u8>> {
    let mut result = b"{\"entries\":[".to_vec();
    list(root, &mut String::new(), 0, &mut result)?;
    if result.last() == Some(&b',') {
        result.pop();
    }
    result.extend_from_slice(b"]}");
    Ok(result)
}

fn list(dir: &Dir, path: &mut String, depth: usize, result: &mut Vec<u8>) -> io::Result<()> {
    for entry in fs::Dir::read_from(&dir.0)? {
        let entry = entry?;
        let name = entry.file_name();
        let Ok(text) = name.to_str() else {
            continue;
        };
        if !valid_name(text) {
            continue;
        }
        let file = match dir.kind(name)? {
            FileType::Directory => None,
            FileType::RegularFile => match dir.file(name) {
                Ok(mut file) => {
                    let (size, hash) = digest(&mut file)?;
                    Some(Content { size, hash })
                }
                Err(e) if e.kind() == io::ErrorKind::InvalidData => continue,
                Err(e) => return Err(e),
            },
            _ => continue,
        };
        let len = path.len();
        if len != 0 {
            path.push('/');
        }
        path.push_str(text);
        if depth == 64 || path.len() > 4096 {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let directory = file.is_none();
        serde_json::to_writer(&mut *result, &Entry { path, file })?;
        result.push(b',');
        if result.len() + 2 > SUPPORT_LIMIT {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        if directory {
            list(&dir.child(name)?, path, depth + 1, result)?;
        }
        path.truncate(len);
    }
    Ok(())
}
