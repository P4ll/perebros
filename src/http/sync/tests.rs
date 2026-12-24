use super::*;
use crate::domain::hex;
use crate::http::tests::client::Reply;
use std::path::Path;
use tokio::io::{BufReader, duplex};

async fn request(
    home: &Path,
    device: &str,
    method: &str,
    endpoint: &str,
    fields: &str,
    body: &[u8],
) -> Reply {
    let head = format!(
        "{method} /sync/{endpoint} HTTP/1.1\r\nHost: localhost\r\nX-Transfer: 1\r\n{fields}\r\n"
    );
    let mut headers = [httparse::EMPTY_HEADER; 32];
    let req = Request::parse(head.as_bytes(), &mut headers, "localhost", "/").unwrap();
    let (mut caller, server) = duplex(8192);
    let (response, ()) = tokio::join!(
        async {
            caller.write_all(body).await.unwrap();
            caller.shutdown().await.unwrap();
            Reply::read(caller).await
        },
        async {
            let mut client = BufReader::new(server);
            match route(&mut client, &req, device.to_owned(), Some(home.to_owned())).await {
                Ok(written) => written.unwrap(),
                Err(status) => response::reject(&mut client, status).await.unwrap(),
            }
            client.shutdown().await.unwrap();
        }
    );
    response
}

#[tokio::test]
async fn nested_files_stream_only_to_the_device_that_enabled_sync() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let peer = "first-device";
    request(home, peer, "GET", "manifest", "", &[])
        .await
        .status(404);
    request(home, peer, "POST", "enable", "", &[])
        .await
        .status(204);
    request(home, peer, "POST", "dir", "X-Sync-Path: nested\r\n", &[])
        .await
        .status(204);

    let data = vec![37; 2 * 1024 * 1024 + 17];
    let hash = hex(ring::digest::digest(&ring::digest::SHA256, &data).as_ref());
    let fields = format!("X-Sync-Path: nested%2Flarge\r\nX-Sync-Hash: {hash}\r\n");
    let create = format!(
        "{fields}X-Sync-Prior: new\r\nContent-Length: {}\r\n",
        data.len()
    );
    request(home, peer, "POST", "file", &create, &data)
        .await
        .status(204);
    let downloaded = request(home, peer, "GET", "file", &fields, &[]).await;
    downloaded.status(200);
    assert_eq!(downloaded.body(), data);
    request(home, "other-device", "GET", "file", &fields, &[])
        .await
        .status(404);
}

#[tokio::test]
async fn incomplete_or_corrupt_upload_keeps_the_previous_file() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let peer = "phone";
    request(home, peer, "POST", "enable", "", &[])
        .await
        .status(204);
    let root = home.join("Perebros/Sync").join(peer);
    std::fs::write(root.join("report"), b"original").unwrap();
    let hash = hex(ring::digest::digest(&ring::digest::SHA256, b"original").as_ref());
    let fields = format!(
        "X-Sync-Path: report\r\nX-Sync-Hash: {hash}\r\nX-Sync-Prior: {hash}\r\nContent-Length: 8\r\n"
    );
    for (body, status) in [(b"cut".as_slice(), 400), (b"modified", 409)] {
        request(home, peer, "POST", "file", &fields, body)
            .await
            .status(status);
        assert_eq!(std::fs::read(root.join("report")).unwrap(), b"original");
        assert_eq!(root.read_dir().unwrap().count(), 2); // Original and activation marker.
    }
}

#[test]
fn path_validation_rejects_traversal_and_reserved_names() {
    for rejected in [
        "",
        "/x",
        "x/",
        "a//b",
        "a/%2e%2e/b",
        "%2fetc",
        "a/%5Cetc",
        "a/%00",
        "a/%FF",
        "a/%",
        "a/%2",
        "a/%2g",
        "a/.Perebros-Sync-temp",
        ".DS_Store",
    ] {
        assert!(parse_path(rejected).is_none(), "{rejected}");
    }
    assert_eq!(
        parse_path("nested%2Freport%20%E2%98%83.pdf").unwrap(),
        [c"nested".to_owned(), c"report ☃.pdf".to_owned()]
    );
}
