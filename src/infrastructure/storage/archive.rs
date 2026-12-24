use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags, openat, statat};
use std::ffi::CStr;
use std::fs::File;
use std::io::{self, BufWriter};
use zip::{ZipWriter, write::SimpleFileOptions};

pub(super) fn create(root: File, name: &str) -> io::Result<File> {
    let mut archive = ZipWriter::new(BufWriter::new(tempfile::tempfile()?));
    let mut path = String::new();
    push_name(&mut path, name)?;
    write_directory(&mut archive, root, &mut path, 0)?;
    archive
        .finish()?
        .into_inner()
        .map_err(|err| err.into_error())
}

fn push_name(path: &mut String, name: &str) -> io::Result<()> {
    if name.is_empty()
        || matches!(name, "." | "..")
        || name
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\' | ':'))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Unsafe ZIP entry name",
        ));
    }
    path.push_str(name);
    Ok(())
}

fn write_directory(
    archive: &mut ZipWriter<BufWriter<File>>,
    directory: File,
    path: &mut String,
    depth: usize,
) -> io::Result<()> {
    if depth == 128 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Folder nested too deeply",
        ));
    }
    path.push('/');
    archive.add_directory(path.as_str(), SimpleFileOptions::default())?;
    let prefix_len = path.len();
    for entry in Dir::read_from(&directory)? {
        let entry = entry?;
        let name = entry.file_name();
        if matches!(name.to_bytes(), b"." | b"..") {
            continue;
        }
        let Some(mut file) = open_entry(&directory, name)? else {
            continue;
        };
        let name = name.to_str().map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "ZIP entry name is not UTF-8")
        })?;
        push_name(path, name)?;
        let info = file.metadata()?;
        if info.is_dir() {
            write_directory(archive, file, path, depth + 1)?;
        } else if info.is_file() {
            archive.start_file(
                path.as_str(),
                SimpleFileOptions::default().large_file(info.len() >= u64::from(u32::MAX)),
            )?;
            io::copy(&mut file, archive)?;
        }
        path.truncate(prefix_len);
    }
    Ok(())
}

fn open_entry(directory: &File, name: &CStr) -> io::Result<Option<File>> {
    let info = statat(directory, name, AtFlags::SYMLINK_NOFOLLOW)?;
    if !matches!(
        FileType::from_raw_mode(info.st_mode),
        FileType::RegularFile | FileType::Directory
    ) {
        return Ok(None);
    }
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    match openat(directory, name, flags, Mode::empty()) {
        Ok(fd) => Ok(Some(fd.into())),
        Err(rustix::io::Errno::LOOP) => Ok(None),
        Err(err) => Err(err.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Read;
    use std::os::unix::fs::symlink;

    #[test]
    fn core_archive_retains_empty_folders_and_skips_symlinks() {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("selected");
        fs::create_dir_all(root.join("nested/empty")).unwrap();
        fs::write(root.join("nested/été.txt"), b"real bytes").unwrap();
        fs::write(parent.path().join("outside"), b"not shared").unwrap();
        symlink(parent.path().join("outside"), root.join("file-link")).unwrap();
        symlink(parent.path(), root.join("folder-link")).unwrap();
        let shared = crate::infrastructure::storage::open(root).unwrap();
        assert_eq!(shared.info.name, "selected.zip");
        assert_eq!(shared.info.size, shared.file.metadata().unwrap().len());
        let mut zip = zip::ZipArchive::new(shared.file).unwrap();
        assert_eq!(zip.len(), 4);
        assert!(zip.by_name("selected/nested/empty/").unwrap().is_dir());
        let mut contents = Vec::new();
        zip.by_name("selected/nested/été.txt")
            .unwrap()
            .read_to_end(&mut contents)
            .unwrap();
        assert_eq!(contents, b"real bytes");
    }

    #[test]
    fn core_archive_rejects_extraction_unsafe_names_and_top_level_symlinks() {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("folder");
        fs::create_dir(&root).unwrap();
        for name in ["..\\escape", "C:evil"] {
            let path = root.join(name);
            fs::write(&path, b"no").unwrap();
            assert_eq!(
                crate::infrastructure::storage::open(root.clone())
                    .err()
                    .unwrap()
                    .kind(),
                io::ErrorKind::InvalidInput
            );
            fs::remove_file(path).unwrap();
        }
        let link = parent.path().join("picked-link");
        symlink(root, &link).unwrap();
        assert!(crate::infrastructure::storage::open(link).is_err());
    }
}
