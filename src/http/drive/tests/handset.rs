use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

#[derive(Deserialize)]
struct Command {
    op: String,
    path: Vec<String>,
    range: Option<String>,
}

pub(super) async fn serve(mut socket: TcpStream, root: PathBuf) {
    let mut placeholders = HashSet::new();
    while let Ok(size) = socket.read_u32().await {
        let mut frame = vec![0; size as usize];
        socket.read_exact(&mut frame).await.unwrap();
        let command: Command = serde_json::from_slice(&frame).unwrap();
        let mut path = root.clone();
        path.extend(command.path);
        let status = match command.op.as_str() {
            "stat" | "list" if path.exists() => {
                let items = listing(&path, command.op == "list");
                response(&mut socket, json!({"status": 200, "items": items})).await;
                continue;
            }
            "get" | "head" if path.is_file() => {
                send_file(
                    &mut socket,
                    &path,
                    command.range.as_deref(),
                    command.op == "get",
                )
                .await;
                continue;
            }
            "ping" => 204,
            "reserve" if !path.exists() => {
                fs::File::create_new(&path).unwrap();
                placeholders.insert(path);
                201
            }
            "reserve" => 412,
            op @ ("put" | "fill") => put(&mut socket, &path, op, &mut placeholders).await,
            "mkdir" if fs::create_dir(&path).is_ok() => 201,
            "mkdir" => 412,
            _ => 404,
        };
        response(&mut socket, json!({"status": status})).await;
    }
}

async fn response(socket: &mut TcpStream, json: Value) {
    let bytes = serde_json::to_vec(&json).unwrap();
    socket.write_u32(bytes.len() as u32).await.unwrap();
    socket.write_all(&bytes).await.unwrap();
}

fn listing(path: &Path, children: bool) -> Vec<Value> {
    fn item(path: &Path) -> Value {
        let metadata = path.metadata().unwrap();
        json!({
            "name": path.file_name().unwrap().to_str().unwrap(),
            "directory": metadata.is_dir(),
            "size": if metadata.is_dir() { 0 } else { metadata.len() },
            "modified": 1_700_000_000_000_u64,
        })
    }
    let mut items = vec![item(path)];
    if children && path.is_dir() {
        for entry in path.read_dir().unwrap() {
            items.push(item(&entry.unwrap().path()));
        }
    }
    items
}

async fn send_file(socket: &mut TcpStream, path: &Path, range: Option<&str>, with_body: bool) {
    let bytes = fs::read(path).unwrap();
    let size = bytes.len();
    let (status, start, end) = if let Some(range) = range {
        let (start, end) = range
            .strip_prefix("bytes=")
            .unwrap()
            .split_once('-')
            .unwrap();
        let start = start.parse::<usize>().unwrap();
        let end = end.parse::<usize>().map_or(size, |end| (end + 1).min(size));
        if start >= end {
            response(socket, json!({"status": 416, "size": size})).await;
            return;
        }
        (206, start, end)
    } else {
        (200, 0, size)
    };
    response(
        socket,
        json!({"status": status, "size": size, "start": start, "length": end - start}),
    )
    .await;
    if with_body {
        socket.write_all(&bytes[start..end]).await.unwrap();
    }
}

async fn put(
    socket: &mut TcpStream,
    path: &Path,
    op: &str,
    placeholders: &mut HashSet<PathBuf>,
) -> u16 {
    let filling = op == "fill" && placeholders.contains(path);
    if path.exists() && !(filling && path.metadata().unwrap().len() == 0) {
        return 412;
    }
    response(socket, json!({"status": 100})).await;
    let Some(bytes) = read_upload(socket).await else {
        return 400;
    };
    if filling {
        let mut out = fs::OpenOptions::new().append(true).open(path).unwrap();
        if !bytes.is_empty() {
            placeholders.remove(path);
        }
        out.write_all(&bytes).unwrap();
        204
    } else {
        fs::File::create_new(path)
            .unwrap()
            .write_all(&bytes)
            .unwrap();
        201
    }
}

async fn read_upload(socket: &mut TcpStream) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    loop {
        match socket.read_u32().await.unwrap() {
            u32::MAX => return None,
            0 => return Some(bytes),
            length => {
                let old = bytes.len();
                bytes.resize(old + length as usize, 0);
                socket.read_exact(&mut bytes[old..]).await.unwrap();
            }
        }
    }
}
