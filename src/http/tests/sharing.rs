use super::*;
use serde_json::{Value, json};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\npayload";

impl TestServer {
    async fn upload(&self, name: &str, headers: &str, bytes: &[u8]) -> String {
        let headers = format!("{headers}X-Filename: {name}\r\n");
        let file = self.desktop("POST upload", &headers, bytes).await.json();
        file["id"].as_str().unwrap().to_owned()
    }
}

struct PrivateShare {
    server: TestServer,
    recipient: String,
    other: String,
    target: String,
    file: String,
}

impl PrivateShare {
    async fn start() -> Self {
        let server = TestServer::start().await;
        let (recipient, target) = server.pair_recipient().await;
        let other = server.pair("Phone%20B").await;
        let file = server
            .upload("private.PNG", &format!("X-Target: {target}\r\n"), PNG)
            .await;
        Self {
            server,
            recipient,
            other,
            target,
            file,
        }
    }
}

fn assert_public_only(state: &Value) {
    assert_eq!(state["files"], json!([]));
    assert_eq!(state["messages"].as_array().unwrap().len(), 1);
    assert_eq!(state["messages"][0]["text"], "public message");
    assert!(state["messages"][0].get("target").is_none());
}

#[tokio::test]
async fn core_private_addresses_are_filtered_in_state_and_events() {
    let share = PrivateShare::start().await;
    let server = &share.server;
    let target = format!("X-Target: {}\r\n", share.target);
    server
        .desktop("POST text", &target, b"addressed secret")
        .await
        .status(204);
    server
        .desktop("POST text", "", b"public message")
        .await
        .status(204);
    server
        .phone("POST text", &share.other, &target, b"not allowed")
        .await
        .status(403);
    server
        .phone("POST text", &share.other, "", b"to desktop only")
        .await
        .status(204);
    server
        .browser("POST text", "", b"from browser")
        .await
        .status(204);

    let desktop = client::events(server.desktop, "/").await.0;
    assert_eq!(desktop["files"][0]["target"], share.target);
    assert_eq!(desktop["messages"][0]["from"], "Browser");
    assert_eq!(desktop["messages"][1]["from"], "Phone B");
    assert_eq!(desktop["messages"][3]["target"], share.target);
    assert_eq!(desktop["received"], json!([]));
    let recipient = server
        .phone("GET state", &share.recipient, "", b"")
        .await
        .json();
    assert_eq!(recipient["files"][0]["id"], share.file);
    assert_eq!(recipient["messages"][1]["text"], "addressed secret");

    let auth = format!("Authorization: Bearer {}\r\n", share.recipient);
    assert_public_only(&server.browser("GET state", &auth, b"").await.json());
    assert_public_only(&client::events(server.phone, &server.prefix).await.0);
    assert_public_only(
        &server
            .phone("GET state", &share.other, "", b"")
            .await
            .json(),
    );
}

#[tokio::test]
async fn core_only_the_desktop_can_revoke_addressed_text() {
    let server = TestServer::start().await;
    let (recipient, id) = server.pair_recipient().await;
    let target = format!("X-Target: {id}\r\n");
    server
        .desktop("POST text", &target, b"secret")
        .await
        .status(204);
    server.desktop("POST text", "", b"public").await.status(204);
    let desktop = server.desktop("GET state", "", b"").await.json();
    let message = desktop["messages"][1]["id"].as_str().unwrap();
    let delete = format!("DELETE text/{message}");
    server.phone(&delete, &recipient, "", b"").await.status(404);
    let state = server.phone("GET state", &recipient, "", b"").await.json();
    assert_eq!(state["messages"][1]["text"], "secret");
    server.desktop(&delete, "", b"").await.status(204);
    let state = server.phone("GET state", &recipient, "", b"").await.json();
    assert_eq!(state["messages"].as_array().unwrap().len(), 1);
    assert_eq!(state["messages"][0]["text"], "public");
}

#[tokio::test]
async fn core_guessed_file_and_preview_links_require_the_paired_recipient() {
    let share = PrivateShare::start().await;
    let server = &share.server;
    let auth = format!("Authorization: Bearer {}\r\n", share.recipient);
    let path = format!("GET files/{}", share.file);
    let preview = format!("GET preview/{}", share.file);
    for op in [&path, &preview] {
        server.browser(op, &auth, b"").await.status(404);
        server.phone(op, &share.other, "", b"").await.status(404);
        server.phone(op, "", "", b"").await.status(401);
        server
            .phone(op, &share.recipient, "", b"")
            .await
            .status(200);
    }
    server.browser("GET devices", "", b"").await.status(404);
    server
        .phone("GET history", &share.recipient, "", b"")
        .await
        .status(404);

    server.desktop("DELETE android", "", b"").await.status(204);
    let devices = server.desktop("GET devices", "", b"").await.json();
    assert_eq!(devices["devices"], json!([]));
    server.desktop(&path, "", b"").await.status(404);
    server
        .phone("GET state", &share.recipient, "", b"")
        .await
        .status(401);
}

#[tokio::test]
async fn core_previews_and_range_probes_do_not_count_as_completed_downloads() {
    let share = PrivateShare::start().await;
    let server = &share.server;
    let token = &share.recipient;
    let preview = format!("GET preview/{}", share.file);
    let media = server
        .phone(&preview, token, "Range: bytes=8-10\r\n", b"")
        .await;
    media.status(206);
    let head = media.head();
    assert!(head.contains("Content-Type: image/png\r\n"));
    assert!(head.contains("Content-Disposition: inline;"));
    assert!(head.contains("X-Content-Type-Options: nosniff\r\n"));
    assert_eq!(media.body(), b"pay");

    let path = format!("GET files/{}", share.file);
    let attachment = server.phone(&path, token, "Range: bytes=8-\r\n", b"").await;
    attachment.status(206);
    assert!(
        attachment
            .head()
            .contains("Content-Disposition: attachment;")
    );
    assert_eq!(attachment.body(), b"payload");
    let history = server.desktop("GET history", "", b"").await.json();
    assert_eq!(history["history"], json!([]));

    let download = server.phone(&path, token, "", b"").await;
    download.status(200);
    assert_eq!(download.body(), PNG);
    let history = server.desktop("GET history", "", b"").await.json();
    let entry = &history["history"][0];
    assert_eq!(entry["name"], "private.PNG");
    assert_eq!(entry["direction"], "sent");
    assert_eq!(entry["size"], PNG.len());
    assert!(entry["time"].as_u64().unwrap() > 0);
}

#[tokio::test]
async fn core_text_rejects_invalid_framing_targets_and_utf8() {
    let server = TestServer::start().await;
    for header in [
        "Content-Length: 0\r\n",
        "",
        "Content-Length: 1\r\nContent-Length: 1\r\n",
        "Transfer-Encoding: chunked\r\n",
        "Content-Length: 1\r\nExpect: 100-continue\r\nX-Target: NOT-AN-ID\r\n",
        "Content-Length: 65537\r\nExpect: 100-continue\r\n",
    ] {
        server.desktop("POST text", header, b"").await.status(400);
    }
    server.desktop("POST text", "", b"\xff").await.status(400);
}

#[tokio::test]
async fn core_incoming_messages_do_not_evict_maximum_size_public_text() {
    let server = TestServer::start().await;
    let max = "é".repeat(32768);
    server
        .desktop("POST text", "", max.as_bytes())
        .await
        .status(204);
    let session = &server.mobile.services.session;
    for _ in 0..101 {
        session
            .add_message(
                "private browser text".into(),
                None,
                crate::domain::Audience::Browser,
            )
            .unwrap();
    }
    let desktop = server.desktop("GET state", "", b"").await.json();
    assert_eq!(desktop["messages"].as_array().unwrap().len(), 101);
    let browser = server.browser("GET state", "", b"").await.json();
    assert_eq!(browser["messages"].as_array().unwrap().len(), 1);
    assert_eq!(browser["messages"][0]["text"], max);
}

#[tokio::test]
async fn core_previews_reject_active_or_disguised_content_without_blocking_downloads() {
    let server = TestServer::start().await;
    for (name, bytes) in [
        ("page.png", b"<html>active</html>".as_slice()),
        ("page.svg", b"<svg/>".as_slice()),
        ("tiny.jpg", b"\xff".as_slice()),
    ] {
        let id = server.upload(name, "", bytes).await;
        server
            .browser(&format!("GET preview/{id}"), "", b"")
            .await
            .status(415);
        let file = server.browser(&format!("GET files/{id}"), "", b"").await;
        file.status(200);
        assert_eq!(file.body(), bytes);
    }
}
