use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use tauri_plugin_larder::larder::{
    ApprovalRequest, ElevationAction, ElevationEnvelope, ElevationPlan, Event, EventSeverity,
    Phase, Progress, RECEIPT_SCHEMA_VERSION, Receipt, RiskItem, RiskKind, Scope,
};
use tauri_plugin_larder::{ApprovalRequestDto, EnvelopeDto, Error, EventDto, InstalledItemDto};

#[test]
fn event_dto_maps_phase_severity_and_progress() {
    let event = Event {
        seq: 3,
        timestamp: SystemTime::UNIX_EPOCH + Duration::from_millis(1_234),
        phase: Phase::Fetching,
        severity: EventSeverity::Warning,
        software_id: "demo-app".to_owned(),
        artifact_id: Some("app".to_owned()),
        message: Some("slow mirror".to_owned()),
        progress: Some(Progress {
            downloaded_bytes: 5,
            total_bytes: Some(10),
        }),
    };

    let dto = EventDto::from(&event);

    assert_eq!(dto.seq, 3);
    assert_eq!(dto.timestamp_ms, 1_234);
    assert_eq!(dto.phase, "fetching");
    assert_eq!(dto.severity, "warning");
    assert_eq!(dto.software_id, "demo-app");
    assert_eq!(dto.artifact_id.as_deref(), Some("app"));
    assert_eq!(dto.message.as_deref(), Some("slow mirror"));
    let progress = dto.progress.expect("progress");
    assert_eq!(progress.downloaded_bytes, 5);
    assert_eq!(progress.total_bytes, Some(10));
}

#[test]
fn approval_request_dto_maps_risks() {
    let request = ApprovalRequest {
        id: 7,
        install_id: Some("install-1".to_owned()),
        software_id: "demo-app".to_owned(),
        summary: "Install Demo App 1.0.0".to_owned(),
        risks: vec![RiskItem {
            kind: RiskKind::Elevation,
            detail: "artifact `app` uses `macos.pkg`".to_owned(),
        }],
    };

    let dto = ApprovalRequestDto::from(&request);

    assert_eq!(dto.id, 7);
    assert_eq!(dto.install_id.as_deref(), Some("install-1"));
    assert_eq!(dto.software_id, "demo-app");
    assert_eq!(dto.risks.len(), 1);
    assert_eq!(dto.risks[0].kind, "elevation");
    assert_eq!(dto.risks[0].detail, "artifact `app` uses `macos.pkg`");
}

#[test]
fn envelope_dto_never_exposes_write_file_contents() {
    let envelope = ElevationEnvelope::new(
        ElevationPlan::new(vec![ElevationAction::WriteFile {
            path: PathBuf::from("/tmp/larder-secret.txt"),
            contents: b"secret-token".to_vec(),
        }]),
        "nonce",
        u64::MAX,
    )
    .expect("envelope");

    let dto = EnvelopeDto::from(&envelope);
    let json = serde_json::to_string(&dto).expect("serialize");

    assert!(
        !json.contains("secret-token"),
        "file contents must never reach the WebView: {json}"
    );
    assert!(json.contains("\"action\":\"write-file\""), "{json}");
    assert!(json.contains("larder-secret.txt"), "{json}");
}

#[test]
fn installed_item_dto_maps_receipt_fields() {
    let receipt = Receipt {
        schema_version: RECEIPT_SCHEMA_VERSION,
        install_id: "install-1".to_owned(),
        software_id: "demo-app".to_owned(),
        software_version: "1.0.0".to_owned(),
        scope: Scope::User,
        install_root: PathBuf::from("/tmp/demo-app/1.0.0"),
        files: Vec::new(),
        directories: Vec::new(),
        uninstall: Vec::new(),
        installed_at_unix: 1_700_000_000,
    };

    let dto = InstalledItemDto::from(&receipt);

    assert_eq!(dto.install_id, "install-1");
    assert_eq!(dto.software_id, "demo-app");
    assert_eq!(dto.software_version, "1.0.0");
    assert_eq!(dto.scope, "user");
    assert_eq!(
        dto.install_root,
        PathBuf::from("/tmp/demo-app/1.0.0").display().to_string()
    );
    assert_eq!(dto.installed_at_unix, 1_700_000_000);
}

#[test]
fn errors_serialize_as_display_strings() {
    let error = Error::UnknownSoftware("missing".to_owned());

    let json = serde_json::to_string(&error).expect("serialize");

    assert_eq!(
        json,
        "\"unknown software `missing`; register it with LarderBuilder::catalog\""
    );
}
