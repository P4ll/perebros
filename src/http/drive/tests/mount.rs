use std::fs;
use std::path::Path;
use std::process::Command;

struct Mount<'a>(&'a Path);

impl<'a> Mount<'a> {
    fn open(url: &str, path: &'a Path) -> Self {
        let output = Command::new("/sbin/mount_webdav")
            .args(["-S", "-o", "nobrowse", url])
            .arg(path)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "mount_webdav: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Self(path)
    }
}

impl Drop for Mount<'_> {
    fn drop(&mut self) {
        let unmounted = Command::new("/sbin/umount").arg(self.0).status();
        if !std::thread::panicking() {
            assert!(
                unmounted.is_ok_and(|status| status.success()),
                "Unmount failed"
            );
        }
    }
}

pub(super) fn copy_files(url: &str) {
    let mount = tempfile::tempdir().unwrap();
    let path = mount.path();
    let _volume = Mount::open(url, path);
    let sample = fs::read_dir(path)
        .unwrap()
        .map(Result::unwrap)
        .find(|entry| entry.file_name().to_string_lossy().starts_with("sample"))
        .unwrap();
    let local = tempfile::tempdir().unwrap();
    let download = local.path().join("from-phone.txt");
    fs::copy(sample.path(), &download).unwrap();
    assert_eq!(fs::read(download).unwrap(), b"0123456789");

    let upload = local.path().join("from-mac.txt");
    fs::write(&upload, b"from Mac file").unwrap();
    fs::create_dir(path.join("uploads")).unwrap();
    fs::copy(upload, path.join("uploads/from-mac.txt")).unwrap();
    fs::File::create(path.join("empty-from-mac.txt")).unwrap();
}
