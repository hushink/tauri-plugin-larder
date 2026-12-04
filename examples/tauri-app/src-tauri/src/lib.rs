//! Example host for the larder Tauri plugin.
//!
//! The demo generates small ZIP artifacts and serves them from a local HTTP
//! server, so it exercises the real `larder-shaul` downloader and the built-in
//! archive installer without external network access. The WebView can only ask
//! for the software ids registered below; manifests, URLs, and roots live in
//! Rust.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

use async_trait::async_trait;
use larder_shaul::ShaulFetcher;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri_plugin_larder::larder::{
    ArchiveZipInstaller, ElevationAction, ElevationEnvelope, ElevationPlan, Error as LarderError,
    InstallCtx, InstallPlan, InstalledArtifact, Installer, Manifest, RiskKind, RiskLevel,
    RiskPolicy, StdElevationActionExecutor, execute_elevation,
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
                        let _ = request
                            .respond(Response::from_string("not found").with_status_code(404));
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

/// A protected location that the elevated helper writes on Windows.
#[cfg(windows)]
fn elevated_target(_install_root: &Path) -> PathBuf {
    PathBuf::from(r"C:\Program Files\LarderDemo")
}

#[cfg(not(windows))]
fn elevated_target(install_root: &Path) -> PathBuf {
    install_root.join("elevated")
}

/// A demo installer that declares real elevation actions, then writes a marker.
///
/// It is registered as `macos.pkg` so larder's built-in risk map asks for
/// SystemPackageManager + Elevation approval before suspending. On Windows the
/// envelope writes under `C:\Program Files`, so the UAC helper is genuinely
/// required.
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
        let target = elevated_target(ctx.install_root);
        Ok(Some(ElevationPlan::new(vec![
            ElevationAction::CreateDir {
                path: target.clone(),
            },
            ElevationAction::WriteFile {
                path: target.join("elevated.txt"),
                contents: b"created by the larder demo elevated helper\n".to_vec(),
            },
        ])))
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, LarderError> {
        // Larder skips installers for artifacts covered by the elevation
        // envelope; the elevated helper already performed the operations.
        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: Vec::new(),
            directories: Vec::new(),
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

#[derive(Debug, Deserialize, Serialize)]
struct ElevationHelperResult {
    executed_actions: usize,
    error: Option<String>,
}

fn write_helper_result(path: &str, result: ElevationHelperResult) {
    if let Ok(bytes) = serde_json::to_vec(&result) {
        let _ = std::fs::write(path, bytes);
    }
}

fn execute_helper(envelope_path: &str) -> ElevationHelperResult {
    let bytes = match std::fs::read(envelope_path) {
        Ok(bytes) => bytes,
        Err(error) => {
            return ElevationHelperResult {
                executed_actions: 0,
                error: Some(format!("cannot read envelope: {error}")),
            };
        }
    };
    let envelope: ElevationEnvelope = match serde_json::from_slice(&bytes) {
        Ok(envelope) => envelope,
        Err(error) => {
            return ElevationHelperResult {
                executed_actions: 0,
                error: Some(format!("cannot parse envelope: {error}")),
            };
        }
    };
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            return ElevationHelperResult {
                executed_actions: 0,
                error: Some(format!("cannot start helper runtime: {error}")),
            };
        }
    };
    match runtime.block_on(execute_elevation(
        &envelope,
        None,
        &StdElevationActionExecutor,
    )) {
        Ok(result) => ElevationHelperResult {
            executed_actions: result.executed_actions,
            error: None,
        },
        Err(error) => ElevationHelperResult {
            executed_actions: 0,
            error: Some(error.to_string()),
        },
    }
}

fn cleanup_helper() -> ElevationHelperResult {
    #[cfg(windows)]
    {
        match std::fs::remove_dir_all(r"C:\Program Files\LarderDemo") {
            Ok(()) => ElevationHelperResult {
                executed_actions: 0,
                error: None,
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => ElevationHelperResult {
                executed_actions: 0,
                error: None,
            },
            Err(error) => ElevationHelperResult {
                executed_actions: 0,
                error: Some(error.to_string()),
            },
        }
    }
    #[cfg(not(windows))]
    {
        ElevationHelperResult {
            executed_actions: 0,
            error: None,
        }
    }
}

/// Runs the elevated helper process when launched with `--elevate`.
///
/// Returns `true` when this process was a helper and the caller should exit.
pub fn run_elevation_helper() -> bool {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("--elevate") => {
            let envelope_path = args.get(2).expect("envelope path");
            let result_path = args.get(3).expect("result path");
            write_helper_result(result_path, execute_helper(envelope_path));
            true
        }
        Some("--cleanup-elevated") => {
            let result_path = args.get(2).expect("result path");
            write_helper_result(result_path, cleanup_helper());
            true
        }
        _ => false,
    }
}

fn run_elevated_helper(args: Vec<OsString>) -> Result<ElevationHelperResult, String> {
    let result_path = std::env::temp_dir().join("larder-elevation-helper-result.json");
    let _ = std::fs::remove_file(&result_path);
    let result_arg = result_path.to_string_lossy().replace('\\', "/");
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let mut command = runas::Command::new(exe);
    for arg in &args {
        command.arg(arg.as_os_str());
    }
    command.arg(&result_arg).show(false).gui(true);
    let _ = command
        .status()
        .map_err(|error| format!("elevation helper failed to start: {error}"))?;

    let bytes = std::fs::read(&result_path)
        .map_err(|error| format!("elevation helper produced no result: {error}"))?;
    let result = serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
    let _ = std::fs::remove_file(&result_path);
    Ok(result)
}

/// Executes the pending envelope through a UAC-elevated helper.
async fn execute_pending_envelope(
    app: &tauri::AppHandle,
    install_id: &str,
) -> Result<ElevationHelperResult, String> {
    let envelope = app
        .larder()
        .pending_elevation(install_id)
        .ok_or_else(|| format!("no pending elevation for `{install_id}`"))?;
    let envelope_path = std::env::temp_dir().join(format!("larder-envelope-{install_id}.json"));
    let envelope_arg = envelope_path.to_string_lossy().replace('\\', "/");
    std::fs::write(
        &envelope_path,
        serde_json::to_vec(&envelope).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;

    let helper = tokio::task::spawn_blocking(move || {
        run_elevated_helper(vec![
            OsString::from("--elevate"),
            OsString::from(envelope_arg),
        ])
    })
    .await;
    let _ = std::fs::remove_file(&envelope_path);
    let result = helper.map_err(|error| error.to_string())??;

    if let Some(error) = result.error {
        return Err(error);
    }
    Ok(result)
}

/// Executes the pending install envelope, then resumes the install.
///
/// The plugin's `resume_elevation` command is intentionally not granted to the
/// WebView; this demo host command calls the Rust API after the helper exits.
#[tauri::command]
async fn elevate_install(app: tauri::AppHandle, install_id: String) -> Result<OutcomeDto, String> {
    let result = execute_pending_envelope(&app, &install_id).await?;
    app.larder()
        .resume_elevation(&install_id, result.executed_actions)
        .await
        .map_err(|error| error.to_string())
}

/// Executes the pending upgrade envelope, then resumes the upgrade.
#[tauri::command]
async fn elevate_upgrade(
    app: tauri::AppHandle,
    install_id: String,
) -> Result<tauri_plugin_larder::UpgradeReply, String> {
    let result = execute_pending_envelope(&app, &install_id).await?;
    app.larder()
        .resume_upgrade_elevation(&install_id, result.executed_actions)
        .await
        .map_err(|error| error.to_string())
}

/// Removes the demo's elevated artifacts through a UAC helper.
#[tauri::command]
async fn cleanup_elevated_demo() -> Result<(), String> {
    #[cfg(windows)]
    {
        if !Path::new(r"C:\Program Files\LarderDemo").exists() {
            return Ok(());
        }
        let result = tokio::task::spawn_blocking(|| {
            run_elevated_helper(vec![OsString::from("--cleanup-elevated")])
        })
        .await
        .map_err(|error| error.to_string())??;
        if let Some(error) = result.error {
            return Err(error);
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        Ok(())
    }
}

pub fn run() {
    let root = demo_root();
    let server = DemoServer::start();

    let fetcher = ShaulFetcher::new(larder_shaul::shaul::Config::default()).expect("shaul fetcher");
    let mut builder = LarderBuilder::new()
        .fetcher(Arc::new(fetcher))
        .installer(Arc::new(ArchiveZipInstaller::new()))
        .installer(Arc::new(ElevatedInstaller))
        // The demo serves artifacts from a local plain-HTTP server; larder
        // accepts HTTPS only unless the host opts in.
        .allow_insecure_transport(true)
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
            elevate_install,
            elevate_upgrade,
            cleanup_elevated_demo
        ])
        .plugin(builder.build())
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
