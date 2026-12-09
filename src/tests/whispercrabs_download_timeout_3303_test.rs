//! #3303: `/whisper` cut the WhisperCrabs download at the lookup's 5 s.
//!
//! `ensure_whispercrabs` built one client with a 5 s ceiling and used it for
//! both the release lookup (a small JSON) and the asset download (~27 MB).
//! `reqwest`'s `.timeout()` bounds the whole exchange *including the body
//! read*, so on a slow line the body was cut mid-stream and the cut surfaced
//! as `error decoding response body` — a message that reads like a corrupt
//! response rather than a timeout, with no hint that the line, not the file,
//! was the problem.
//!
//! Two properties are pinned here. A body that needs longer than the lookup
//! ceiling must still land, and a failed download must not strand a user who
//! already has a working helper. Both run against a local server: nothing
//! touches GitHub or the live home.

use crate::tui::app::dialogs::{WHISPERCRABS_BIN, ensure_whispercrabs_in};
use std::time::Duration;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// A zip holding the helper at its root, which is what the release asset is.
fn helper_zip() -> Vec<u8> {
    use std::io::Write;
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut buf);
        writer
            .start_file(WHISPERCRABS_BIN, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(b"MZ-helper").unwrap();
        writer.finish().unwrap();
    }
    buf.into_inner()
}

/// The asset name the installer selects on this platform.
fn asset_name() -> String {
    format!(
        "whispercrabs-{}-{}.zip",
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

/// A release payload pointing at `download_url`.
fn release_json(download_url: &str) -> String {
    serde_json::json!({
        "tag_name": "v9.9.9",
        "assets": [{
            "name": asset_name(),
            "browser_download_url": download_url,
        }],
    })
    .to_string()
}

/// Serve `body` in two halves with `delay` between them.
///
/// This is the slow line the regression needs: the response headers and the
/// first half arrive at once, then the connection stalls past any deadline
/// shorter than `delay` before the rest lands. A plain mockito response is
/// written in one go and cannot reproduce a body read that outlives a ceiling.
async fn slow_body_server(body: Vec<u8>, delay: Duration) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = [0u8; 2048];
        let _ = socket.read(&mut request).await;
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/zip\r\n\r\n",
            body.len()
        );
        socket.write_all(head.as_bytes()).await.unwrap();
        let half = body.len() / 2;
        socket.write_all(&body[..half]).await.unwrap();
        socket.flush().await.unwrap();
        tokio::time::sleep(delay).await;
        socket.write_all(&body[half..]).await.unwrap();
        let _ = socket.flush().await;
        let _ = socket.shutdown().await;
    });
    format!("http://{addr}/asset")
}

#[tokio::test]
async fn a_download_slower_than_the_lookup_ceiling_still_installs() {
    // The regression itself. The old shared client cut this body at 5 s; the
    // request-level ceiling must let it finish.
    let dir = TempDir::new().unwrap();
    let bin_dir = dir.path().join("bin");

    let asset_url = slow_body_server(helper_zip(), Duration::from_secs(6)).await;
    let mut server = mockito::Server::new_async().await;
    let api_url = format!("{}/releases/latest", server.url());
    let _release = server
        .mock("GET", "/releases/latest")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(release_json(&asset_url))
        .create_async()
        .await;

    let path = ensure_whispercrabs_in(crate::utils::http::shared(), &bin_dir, &api_url)
        .await
        .expect("a download slower than the lookup ceiling must still install");

    assert!(path.is_file());
    assert_eq!(std::fs::read(&path).unwrap(), b"MZ-helper");
}

#[tokio::test]
async fn a_failed_download_keeps_a_usable_cached_binary() {
    // A user who already has a working helper must not be locked out because
    // GitHub or the line failed today: the stale cache still runs /whisper,
    // and the next launch retries.
    let dir = TempDir::new().unwrap();
    let bin_dir = dir.path().join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let cached = bin_dir.join(WHISPERCRABS_BIN);
    std::fs::write(&cached, b"MZ-cached").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&cached, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let mut server = mockito::Server::new_async().await;
    let asset_url = format!("{}/asset", server.url());
    let api_url = format!("{}/releases/latest", server.url());
    let _release = server
        .mock("GET", "/releases/latest")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(release_json(&asset_url))
        .create_async()
        .await;
    let _asset = server
        .mock("GET", "/asset")
        .with_status(500)
        .create_async()
        .await;

    let path = ensure_whispercrabs_in(crate::utils::http::shared(), &bin_dir, &api_url)
        .await
        .expect("a failed download must fall back to the cached binary");

    assert_eq!(path, cached);
    assert_eq!(std::fs::read(&path).unwrap(), b"MZ-cached");
}

#[tokio::test]
async fn a_failed_download_with_no_cache_is_still_an_error() {
    // The fallback must not swallow a real failure: a machine with no helper
    // has to hear about it, or `/whisper` fails later with a cryptic spawn
    // error instead.
    let dir = TempDir::new().unwrap();
    let bin_dir = dir.path().join("bin");

    let mut server = mockito::Server::new_async().await;
    let asset_url = format!("{}/asset", server.url());
    let api_url = format!("{}/releases/latest", server.url());
    let _release = server
        .mock("GET", "/releases/latest")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(release_json(&asset_url))
        .create_async()
        .await;
    let _asset = server
        .mock("GET", "/asset")
        .with_status(500)
        .create_async()
        .await;

    let err = ensure_whispercrabs_in(crate::utils::http::shared(), &bin_dir, &api_url)
        .await
        .expect_err("a failed download with no cache must surface");

    assert!(
        err.to_string().contains("no usable binary is cached"),
        "unexpected error: {err}"
    );
}
