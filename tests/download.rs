use std::io::{Cursor, Write};
use std::sync::Arc;
use std::thread;

use larder::{ArchiveZipInstaller, JsonReceiptStore, Manifest, Session};
use larder_shaul::ShaulFetcher;
use sha2::{Digest, Sha256};
use tiny_http::{Header, Response, Server};

fn zip_with_marker() -> Vec<u8> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut archive = zip::ZipWriter::new(&mut cursor);
        let options = zip::write::SimpleFileOptions::default();
        archive
            .start_file("marker.txt", options)
            .expect("zip entry");
        archive
            .write_all(b"downloaded over http")
            .expect("zip write");
        archive.finish().expect("zip finish");
    }
    cursor.into_inner()
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[tokio::test]
async fn shaul_downloads_over_http_and_the_archive_installer_installs() {
    let bytes = zip_with_marker();
    let hash = sha256_hex(&bytes);

    let server = Server::http("127.0.0.1:0").expect("artifact server");
    let url = format!("http://{}/demo.zip", server.server_addr());
    thread::spawn(move || {
        for request in server.incoming_requests() {
            if request.url() == "/demo.zip" {
                let response = Response::from_data(bytes.clone()).with_header(
                    Header::from_bytes("Content-Type", "application/zip").expect("header"),
                );
                let _ = request.respond(response);
            } else {
                let _ = request.respond(Response::from_string("not found").with_status_code(404));
            }
        }
    });

    let root = tempfile::tempdir().expect("root");
    let receipts = tempfile::tempdir().expect("receipts");
    let work = tempfile::tempdir().expect("work");
    let state = tempfile::tempdir().expect("shaul state");

    let mut config = larder_shaul::shaul::Config::default();
    config.state_dir = Some(state.path().to_path_buf());

    let session = Session::builder()
        .fetcher(Arc::new(ShaulFetcher::new(config).expect("fetcher")))
        .installer(Arc::new(ArchiveZipInstaller::new()))
        .receipt_store(Arc::new(JsonReceiptStore::new(receipts.path())))
        .work_dir(work.path())
        .allow_insecure_transport(true)
        .build()
        .expect("session");

    let manifest = format!(
        r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = {{ url = "{url}" }}
verify = {{ sha256 = "{hash}" }}
installer = {{ kind = "archive.zip" }}
"#
    );
    let plan = Manifest::from_toml(&manifest)
        .expect("manifest")
        .plan("demo-app")
        .expect("software")
        .private_root(root.path());

    let outcome = session.install(plan).await.expect("install");

    assert_eq!(outcome.installed, vec!["app".to_owned()]);
    assert!(outcome.receipt_id.is_some());
    let marker = outcome.paths.install_root.join("marker.txt");
    assert_eq!(
        std::fs::read_to_string(marker).expect("marker file"),
        "downloaded over http"
    );
}
