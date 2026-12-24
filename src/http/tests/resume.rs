use super::*;
use crate::domain::{Audience, FileInfo, SharedFile};
use tokio::io::{AsyncReadExt, DuplexStream, duplex};

async fn download(
    socket: DuplexStream,
    session: &Session,
    item: Arc<SharedFile>,
    range: &str,
) -> io::Result<bool> {
    let head = format!("GET /files/item HTTP/1.1\r\nHost: test\r\n{range}\r\n");
    let mut headers = [httparse::EMPTY_HEADER; 8];
    let req = request::Request::parse(head.as_bytes(), &mut headers, "test", "/").unwrap();
    response::download(
        &mut BufReader::new(socket),
        session,
        item,
        &req,
        Audience::Device("test phone"),
        false,
    )
    .await
}

#[tokio::test]
async fn core_history_records_one_interrupted_then_resumed_download() {
    let file = tempfile::tempfile().unwrap();
    let size = 2 * 1024 * 1024;
    file.set_len(size).unwrap();
    let info = FileInfo {
        name: "resumed.bin".into(),
        size,
    };
    let item = Arc::new(SharedFile::new(info, file, None));
    let session = Session::default();

    let (socket, reader) = duplex(64 * 1024);
    let interrupt = async move {
        let mut partial = reader.take(600 * 1024);
        tokio::io::copy(&mut partial, &mut tokio::io::sink())
            .await
            .unwrap();
        assert_eq!(partial.limit(), 0);
    };
    let (sent, ()) = tokio::join!(download(socket, &session, item.clone(), ""), interrupt);
    assert_eq!(sent.unwrap_err().kind(), io::ErrorKind::BrokenPipe);
    assert!(session.history().await.unwrap().is_empty());

    let (socket, reader) = duplex(64 * 1024);
    let (sent, reply) = tokio::join!(
        download(socket, &session, item, "Range: bytes=262144-\r\n"),
        client::Reply::read(reader)
    );
    assert!(sent.unwrap());
    reply.status(206);
    assert_eq!(reply.body().len(), size as usize - 262144);
    let entries = session.history().await.unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(
        serde_json::to_value(&entries[0]).unwrap()["name"],
        "resumed.bin"
    );
}
