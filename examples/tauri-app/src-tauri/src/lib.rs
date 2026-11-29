//! Example host for the larder Tauri plugin.
//!
//! The WebView can only ask for the software ids registered below; the
//! manifests, fetcher, installer, and roots all live in Rust.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tauri_plugin_larder::larder::{
    Error, FetchRequest, FetchedArtifact, Fetcher, InstallCtx, InstalledArtifact, InstalledFile,
    Installer, Manifest, RiskKind, RiskLevel, RiskPolicy,
};
use tauri_plugin_larder::LarderBuilder;

/// A demo catalog: ids, display names, and semver versions.
const CATALOG: &[(&str, &str, &str)] = &[
    ("runtime-vc", "Visual C++ 运行时 x64", "14.40.33810"),
    ("opencv", "OpenCV 4.10 运行库", "4.10.0"),
    ("vision-engine", "窗口识别引擎", "1.2.0"),
    ("ppocr-model", "OCR 模型 ppocr-v4-lite", "4.0.0"),
    ("yolo-model", "视觉识别模型 yolo11n-game", "1.3.0"),
    ("qwen-model", "本地大模型 qwen2.5-3b", "2.5.0"),
    ("voice-optional", "语音提示包（可选）", "1.0.0"),
];

fn manifest(id: &str, name: &str, version: &str) -> String {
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
source = {{ url = "https://example.com/{id}.zip" }}
verify = {{ sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }}
installer = {{ kind = "archive.zip" }}
"#
    )
}

/// A stable per-user root so `list_installed` survives restarts.
fn demo_root() -> PathBuf {
    directories::ProjectDirs::from("com", "larder", "demo")
        .map(|dirs| dirs.data_dir().join("components"))
        .unwrap_or_else(|| std::env::temp_dir().join("larder-demo").join("components"))
}

/// Stands in for a real download: reports staged progress, then writes
/// deterministic bytes so the demo runs offline.
struct DemoFetcher;

#[async_trait]
impl Fetcher for DemoFetcher {
    async fn fetch(&self, request: FetchRequest<'_>) -> Result<FetchedArtifact, Error> {
        std::fs::create_dir_all(request.destination_dir)?;
        let total = request.artifact.verify.size.unwrap_or(5);
        for step in 1..=10u64 {
            request.progress.report(total * step / 10, Some(total));
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
        let path = request
            .destination_dir
            .join(format!("{}.bin", request.artifact.id));
        std::fs::write(&path, b"hello")?;
        Ok(FetchedArtifact { path, size: 5 })
    }
}

/// Stands in for the built-in archive installer; writes one marker file.
struct DemoInstaller;

#[async_trait]
impl Installer for DemoInstaller {
    fn kind(&self) -> &'static str {
        "archive.zip"
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        std::fs::create_dir_all(ctx.install_root)?;
        let marker = ctx.install_root.join("marker.txt");
        std::fs::write(&marker, b"hello")?;
        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: vec![InstalledFile { path: marker }],
            directories: Vec::new(),
        })
    }
}

pub fn run() {
    let root = demo_root();
    let mut builder = LarderBuilder::new()
        .fetcher(Arc::new(DemoFetcher))
        .installer(Arc::new(DemoInstaller))
        // Rollback deletes files, so the demo asks the UI before doing it.
        .risk_policy(
            RiskPolicy::default().with(RiskKind::DestructiveDelete, RiskLevel::RequireApproval),
        );

    for (id, name, version) in CATALOG {
        let plan = Manifest::from_toml(&manifest(id, name, version))
            .expect("demo manifest")
            .plan(id)
            .expect("demo software")
            .private_root(root.clone());
        builder = builder.catalog(plan);
    }

    tauri::Builder::default()
        .plugin(builder.build())
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
