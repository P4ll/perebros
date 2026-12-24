use serde::{Serialize, de::DeserializeOwned};
use std::fs::{self, DirBuilder, File, Metadata, OpenOptions, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub fn support_directory() -> io::Result<PathBuf> {
    let support = std::env::home_dir()
        .ok_or_else(|| io::Error::other("Home directory not found"))?
        .join("Library/Application Support");
    fs::create_dir_all(&support)?;
    directory(support.join("Perebros"))
}

pub fn directory(path: PathBuf) -> io::Result<PathBuf> {
    match DirBuilder::new().mode(0o700).create(&path) {
        Ok(()) => (),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => (),
        Err(err) => return Err(err),
    }
    let metadata = fs::symlink_metadata(&path)?;
    require_private(&metadata, metadata.is_dir())?;
    Ok(path)
}

fn require_private(metadata: &Metadata, expected_type: bool) -> io::Result<()> {
    if !expected_type
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o077 != 0
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Perebros storage must be private and owned by the current user",
        ));
    }
    Ok(())
}

pub fn open_private(path: &Path, create: bool) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(create)
        .create(create)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    require_private(&metadata, metadata.is_file())?;
    Ok(file)
}

pub fn read_private<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    match open_private(path, false) {
        Ok(file) => serde_json::from_reader(io::BufReader::new(file))
            .map(Some)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Invalid Perebros storage")),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

pub fn write_private(path: &Path, data: &(impl Serialize + ?Sized)) -> io::Result<()> {
    let mut temp = tempfile::Builder::new()
        .permissions(Permissions::from_mode(0o600))
        .tempfile_in(path.parent().unwrap())?;
    {
        let mut output = io::BufWriter::new(temp.as_file_mut());
        serde_json::to_writer(&mut output, data)?;
        output.flush()?;
    }
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}
