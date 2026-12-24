use super::*;
use std::io::Write;
use std::os::unix::fs::symlink;
use tempfile::tempdir;

#[test]
fn opt_in_is_peer_scoped_and_never_follows_links() -> io::Result<()> {
    let temp = tempdir()?;
    let home = temp.path();
    let a = "first-device";
    let b = "second-device";
    assert!(root(home, a, false).is_err());
    assert!(!home.join("Perebros").exists());
    let outside = home.join("outside");
    std::fs::create_dir(&outside)?;
    symlink(&outside, home.join("Perebros"))?;
    assert!(root(home, a, true).is_err());
    assert!(!outside.join("Sync").exists());
    std::fs::remove_file(home.join("Perebros"))?;
    let first = root(home, a, true)?;
    let second = root(home, b, true)?;
    first.mkdir(c"nested")?;
    assert!(second.child(c"nested").is_err());
    let path = home.join("Perebros/Sync").join(a);
    std::fs::write(outside.join("private"), b"private")?;
    symlink(&outside, path.join("outside"))?;
    symlink(outside.join("private"), path.join("alias"))?;
    std::fs::hard_link(outside.join("private"), path.join("hardlink"))?;
    assert!(first.child(c"outside").is_err());
    assert!(first.file(c"alias").is_err());
    assert!(first.file(c"hardlink").is_err());
    assert_eq!(manifest(&first)?, br#"{"entries":[{"path":"nested"}]}"#);
    Ok(())
}

#[test]
fn staged_writes_preserve_existing_and_incomplete_files_are_invisible() -> io::Result<()> {
    let temp = tempdir()?;
    let id = "device";
    let dir = temp.path().join("Perebros/Sync").join(id);
    let open = || root(temp.path(), id, true);
    let (stage, mut file) = open()?.stage()?;
    file.write_all(b"incomplete")?;
    assert_eq!(manifest(&open()?)?, br#"{"entries":[]}"#);
    drop(stage);
    assert_eq!(std::fs::read_dir(&dir)?.count(), 1); // Activation marker only.

    let install = |bytes: &[u8], prior| -> io::Result<()> {
        let (stage, mut file) = open()?.stage()?;
        file.write_all(bytes)?;
        stage.install(c"file", prior)
    };
    install(b"", None)?;
    assert!(install(b"other", None).is_err());
    assert!(install(b"other", Some("stale")).is_err());
    assert_eq!(std::fs::read(dir.join("file"))?, b"");
    let empty = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    install(b"updated", Some(empty))?;
    assert_eq!(std::fs::read(dir.join("file"))?, b"updated");
    assert_eq!(std::fs::read_dir(&dir)?.count(), 2);
    Ok(())
}
