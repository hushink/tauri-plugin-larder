//! Example host for the larder Tauri plugin.
//!
//! The demo generates small ZIP artifacts and serves them from a local HTTP
//! server, so it exercises the real `larder-shaul` downloader and the built-in
//! archive installer without external network access. The WebView can only ask
//! for the software ids registered below; manifests, URLs, and roots live in
//! Rust.

use std::collections::HashMap;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

use async_trait::async_trait;
use larder_shaul::ShaulFetcher;
use sha2::{Digest, Sha256};
use tauri_plugin_larder::larder::{
    ArchiveZipInstaller, ElevationAction, ElevationPlan, Error as LarderError, InstallCtx,
    InstallPlan, InstalledArtifact, InstalledFile, Installer, Manifest, RiskKind, RiskLevel,
    RiskPolicy,
};
use tauri_plugin_larder::{LarderBuilder, LarderExt, OutcomeDto};
use tiny_http::{Header, Response, Server};

/// A demo catalog: ids, display names, and semver versions.
const CATALOG: &[(&str, &str, &str)] = &[
    ("runtime-vc", "Visual C++ 运行时 x64", "14.40.33810"),
    ("opencv", "OpenCV 4.10 运行库", "4.10.0"),
    ("vision-engine", "窗口识别引擎", "1.2.0"),
    ("ppocr-model", "OCR 模型 ppocr-v4-lite", "4.0.0"),
    ("yolo-model", "视觉识别模型 yolo11n-game", "1.3.0"),
    ("qwen-model", "本地大模型 qwen2.5-3b", "2.5.0"),
    ("voice-optional", "语音提示包（可选）", "1.0.0"),
    ("elevated-demo", "系统组件 · 需要提权", "1.0.0"),
];

fn installer_kind(id: &str) -> &'static str {
    if id == "elevated-demo" {
        // Larder maps `macos.pkg` to SystemPackageManager + Elevation risks.
        // The demo installer registered for this kind only writes a marker.
        "macos.pkg"
    } else {
        "archive.zip"
    }
}

/// A stable per-user root so `list_installed` survives restarts.
fn demo_root() -> PathBuf {
    directories::ProjectDirs::from("com", "larder", "demo")
        .map(|dirs| dirs.data_dir().join("components"))
        .unwrap_or_else(|| std::env::temp_dir().join("larder-demo").join("components"))
}

fn next_version(version: &str) -> Result<String, String> {
    let mut parsed = semver::Version::parse(version).map_err(|error| error.to_string())?;
    parsed.patch += 1;
    Ok(parsed.to_string())
}

struct DemoArtifact {
    bytes: Vec<u8>,
    sha256: String,
}

fn build_artifact(id: &str, name: &str, version: &str) -> DemoArtifact {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut archive = zip::ZipWriter::new(&mut cursor);
        let options = zip::write::SimpleFileOptions::default();
        archive
            .start_file("marker.txt", options)
            .expect("zip entry");
        archive
            .write_all(format!("{id} | {name} | {version}\n").as_bytes())
            .expect("zip write");
        archive.finish().expect("zip finish");
    }

    let bytes = cursor.into_inner();
    let digest = Sha256::digest(&bytes);
    let sha256 = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    DemoArtifact { bytes, sha256 }
}

/// Serves versioned ZIP artifacts over HTTP for the real downloader.
struct DemoServer {
    base_url: String,
    files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
}

impl DemoServer {
    fn start() -> Self {
        let server = Server::http("127.0.0.1:0").expect("demo artifact server");
        let base_url = format!("http://{}", server.server_addr());
        let files = Arc::new(Mutex::new(HashMap::new()));
        let routes = files.clone();

        thread::spawn(move || {
            for request in server.incoming_requests() {
                let path = request.url().trim_start_matches('/').to_owned();
                let bytes = routes.lock().expect("artifact map").get(&path).cloned();
                match bytes {
                    Some(bytes) => {
                        let response = Response::from_data(bytes).with_header(
                            Header::from_bytes("Content-Type", "application/zip")
                                .expect("content type"),
                        );
                        let _ = request.respond(response);
                    }
                    None => {
                        let _ =
                            request.respond(Response::from_string("not found").with_status_code(404));
                    }
                }
            }
        });

        Self { base_url, files }
    }

    /// Publishes one version and returns its URL and SHA-256.
    fn publish(&self, id: &str, name: &str, version: &str) -> (String, String) {
        let artifact = build_artifact(id, name, version);
        let path = format!("{id}-{version}.zip");
        self.files
            .lock()
            .expect("artifact map")
            .insert(path.clone(), artifact.bytes);
        (format!("{}/{}", self.base_url, path), artifact.sha256)
    }
}

fn manifest(
    id: &str,
    name: &str,
    version: &str,
    url: &str,
    sha256: &str,
    installer_kind: &str,
) -> String {
    format!(
        r#"
schema_version = 1

[[software]]
id = "{id}"
name = "{name}"
version = "{version}"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = {{ url = "{url}" }}
verify = {{ sha256 = "{sha256}" }}
installer = {{ kind = "{installer_kind}" }}
"#
    )
}

fn build_plan(
    root: &Path,
    id: &str,
    name: &str,
    version: &str,
    url: &str,
    sha256: &str,
) -> InstallPlan {
    Manifest::from_toml(&manifest(
        id,
        name,
        version,
        url,
        sha256,
        installer_kind(id),
    ))
    .expect("demo manifest")
    .plan(id)
    .expect("demo software")
    .private_root(root.to_path_buf())
}

/// A demo installer that declares one elevation action, then writes a marker.
///
/// It is registered as `macos.pkg` so larder's built-in risk map asks for
/// SystemPackageManager + Elevation approval before suspending. No real OS
/// elevation happens; the demo host resumes the envelope.
struct ElevatedInstaller;

#[async_trait]
impl Installer for ElevatedInstaller {
    fn kind(&self) -> &'static str {
        "macos.pkg"
    }

    fn elevation_actions(
        &self,
        ctx: &InstallCtx<'_>,
    ) -> Result<Option<ElevationPlan>, LarderError> {
        Ok(Some(ElevationPlan::new(vec![ElevationAction::CreateDir {
            path: ctx.install_root.join("elevated"),
        }])))
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, LarderError> {
        let elevated = ctx.install_root.join("elevated");
        std::fs::create_dir_all(&elevated)?;
        let marker = elevated.join("elevated-marker.txt");
        std::fs::write(&marker, b"elevated demo")?;
        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: vec![InstalledFile { path: marker }],
            directories: vec![elevated],
        })
    }
}

struct DemoState {
    server: DemoServer,
    root: PathBuf,
}

/// Bumps every catalog entry by one patch version and republishes its artifact.
#[tauri::command]
fn simulate_release(
    app: tauri::AppHandle,
    state: tauri::State<'_, DemoState>,
) -> Result<(), String> {
    for (id, name, fallback_version) in CATALOG {
        // larder's upgrade path does not take elevation handoffs; keep the
        // elevated demo pinned to its installed version.
        if *id == "elevated-demo" {
            continue;
        }
        let current = app
            .larder()
            .catalog()
            .into_iter()
            .find(|item| item.software_id == *id)
            .map(|item| item.version)
            .unwrap_or_else(|| (*fallback_version).to_owned());
        let next = next_version(&current)?;
        let (url, sha256) = state.server.publish(id, name, &next);
        let plan = build_plan(&state.root, id, name, &next, &url, &sha256);
        app.larder().upsert_catalog(plan);
    }
    Ok(())
}

/// Simulates the host executing the approved envelope, then resumes in Rust.
///
/// The plugin's `resume_elevation` command is intentionally not granted to the
/// WebView; the demo host calls the Rust API instead.
#[tauri::command]
async fn simulate_elevation(
    app: tauri::AppHandle,
    install_id: String,
    executed_actions: usize,
) -> Result<OutcomeDto, String> {
    app.larder()
        .resume_elevation(&install_id, executed_actions)
        .await
        .map_err(|error| error.to_string())
}

pub fn run() {
    let root = demo_root();
    let server = DemoServer::start();

    let fetcher =
        ShaulFetcher::new(larder_shaul::shaul::Config::default()).expect("shaul fetcher");
    let mut builder = LarderBuilder::new()
        .fetcher(Arc::new(fetcher))
        .installer(Arc::new(ArchiveZipInstaller::new()))
        .installer(Arc::new(ElevatedInstaller))
        // Rollback deletes files, so the demo asks the UI before doing it.
        .risk_policy(
            RiskPolicy::default().with(RiskKind::DestructiveDelete, RiskLevel::RequireApproval),
        );

    for (id, name, version) in CATALOG {
        let (url, sha256) = server.publish(id, name, version);
        builder = builder.catalog(build_plan(&root, id, name, version, &url, &sha256));
    }

    tauri::Builder::default()
        .manage(DemoState { server, root })
        .invoke_handler(tauri::generate_handler![
            simulate_release,
            simulate_elevation
        ])
        .plugin(builder.build())
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
