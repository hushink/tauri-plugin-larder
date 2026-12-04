use std::path::PathBuf;

use tauri_plugin_larder::larder::{
    ElevationAction, ElevationEnvelope, ElevationPlan, RECEIPT_SCHEMA_VERSION, Receipt, Scope,
};
use tauri_plugin_larder::{
    EnvelopeDto, Error, InstallReply, InstalledItemDto, RecoveryAction, RecoveryReply,
    UninstallReply,
};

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
    .expect("envelope")
    .with_mac(b"test-mac-key")
    .expect("mac");

    let dto = EnvelopeDto::from(&envelope);
    let json = serde_json::to_string(&dto).expect("serialize");

    assert!(
        !json.contains("secret-token"),
        "file contents must never reach the WebView: {json}"
    );
    assert!(
        !json.contains("\"mac\""),
        "the envelope MAC must stay with the Rust host: {json}"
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
fn replies_serialize_struct_variant_fields_as_camel_case() {
    let envelope = EnvelopeDto::from(
        &ElevationEnvelope::new(
            ElevationPlan::new(vec![ElevationAction::CreateDir {
                path: PathBuf::from("/tmp/larder"),
            }]),
            "nonce",
            u64::MAX,
        )
        .expect("envelope"),
    );

    let install = InstallReply::AwaitingElevation {
        install_id: "install-1".to_owned(),
        software_id: "demo-app".to_owned(),
        envelope: envelope.clone(),
    };
    let value = serde_json::to_value(&install).expect("serialize");
    assert_eq!(value["state"], "awaitingElevation");
    assert_eq!(value["installId"], "install-1");
    assert_eq!(value["softwareId"], "demo-app");
    assert!(value.get("install_id").is_none(), "{value}");

    let uninstall = UninstallReply::AwaitingElevation {
        install_id: "install-1".to_owned(),
        envelope: envelope.clone(),
    };
    let value = serde_json::to_value(&uninstall).expect("serialize");
    assert_eq!(value["installId"], "install-1");
    assert!(value.get("install_id").is_none(), "{value}");

    let recovery = RecoveryReply::AwaitingElevation {
        install_id: "install-1".to_owned(),
        software_id: "demo-app".to_owned(),
        envelope,
    };
    let value = serde_json::to_value(&recovery).expect("serialize");
    assert_eq!(value["installId"], "install-1");
    assert_eq!(value["softwareId"], "demo-app");
    assert!(value.get("install_id").is_none(), "{value}");
}

#[test]
fn errors_serialize_with_a_stable_code_and_message() {
    let error = Error::UnknownSoftware("missing".to_owned());

    let value = serde_json::to_value(&error).expect("serialize");

    assert_eq!(value["code"], "unknownSoftware");
    assert_eq!(
        value["message"],
        "unknown software `missing`; register it with LarderBuilder::catalog"
    );
}

#[test]
fn plugin_errors_have_stable_codes() {
    let cases = [
        (
            Error::UnknownSoftware("missing".to_owned()),
            "unknownSoftware",
        ),
        (Error::UnknownApproval(7), "unknownApproval"),
        (
            Error::MissingHandoff("install-1".to_owned()),
            "missingHandoff",
        ),
        (Error::MissingSoftwareId, "missingSoftwareId"),
    ];

    for (error, expected) in cases {
        let value = serde_json::to_value(&error).expect("serialize");
        assert_eq!(value["code"], expected, "unexpected code for {error}");
    }
}

#[test]
fn recovery_actions_deserialize_from_known_values_only() {
    assert_eq!(
        serde_json::from_str::<RecoveryAction>("\"abandon\"").expect("abandon"),
        RecoveryAction::Abandon
    );
    assert_eq!(
        serde_json::from_str::<RecoveryAction>("\"rollback\"").expect("rollback"),
        RecoveryAction::Rollback
    );
    assert_eq!(
        serde_json::from_str::<RecoveryAction>("\"resume\"").expect("resume"),
        RecoveryAction::Resume
    );
    assert!(serde_json::from_str::<RecoveryAction>("\"restart\"").is_err());
}

#[test]
fn larder_cancellation_maps_to_a_stable_code() {
    let error = Error::Larder(tauri_plugin_larder::larder::Error::Cancelled);

    let value = serde_json::to_value(&error).expect("serialize");

    assert_eq!(value["code"], "cancelled");
}

#[test]
fn larder_source_and_fetch_errors_have_stable_codes() {
    let source = Error::Larder(tauri_plugin_larder::larder::Error::Source(
        "insecure transport".to_owned(),
    ));
    let fetch = Error::Larder(tauri_plugin_larder::larder::Error::Fetch(
        "mirror unavailable".to_owned(),
    ));

    assert_eq!(
        serde_json::to_value(&source).expect("serialize")["code"],
        "source"
    );
    assert_eq!(
        serde_json::to_value(&fetch).expect("serialize")["code"],
        "fetch"
    );
}
