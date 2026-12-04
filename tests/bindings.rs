#![cfg(feature = "ts")]

use tauri_plugin_larder::{
    ActionDto, ApprovalRequestDto, ArtifactSummaryDto, BatchErrorDto, BatchInstallItem,
    CatalogItemDto, ElevationRequiredDto, EnvelopeDto, EnvironmentDto, EventDto, InstallReply,
    InstalledItemDto, InstalledPathsDto, OutcomeDto, PreviousVersionDto, ProcessUsageDto,
    ProgressDto, RecoveryAction, RecoveryItemDto, RecoveryReply, RiskItemDto, RollbackReportDto,
    UninstallOutcomeDto, UninstallReply, UpgradeReply,
};
use ts_rs::TS;

/// The generated file is the contract the hand-written `index.ts` mirrors.
/// Regenerate with `UPDATE_BINDINGS=1 cargo test --features ts --test bindings`.
#[test]
fn typescript_bindings_match_the_checked_in_contract() {
    let dir = tempfile::tempdir().expect("bindings dir");
    let cfg = ts_rs::Config::new()
        .with_large_int("number")
        .with_out_dir(dir.path());

    macro_rules! export {
        ($($ty:ty),* $(,)?) => {
            $(<$ty>::export_all(&cfg).expect("export bindings");)*
        };
    }
    export!(
        ArtifactSummaryDto,
        CatalogItemDto,
        InstalledItemDto,
        ProgressDto,
        EventDto,
        RiskItemDto,
        ApprovalRequestDto,
        ActionDto,
        EnvelopeDto,
        EnvironmentDto,
        InstalledPathsDto,
        OutcomeDto,
        ProcessUsageDto,
        UninstallOutcomeDto,
        PreviousVersionDto,
        UpgradeReply,
        InstallReply,
        UninstallReply,
        RecoveryAction,
        RecoveryItemDto,
        RollbackReportDto,
        RecoveryReply,
        ElevationRequiredDto,
        BatchErrorDto,
        BatchInstallItem,
    );

    let generated = std::fs::read_to_string(dir.path().join("bindings.ts"))
        .expect("ts-rs must write bindings.ts");

    let checked_in_path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("guest-js/bindings.ts");

    if std::env::var_os("UPDATE_BINDINGS").is_some() {
        std::fs::write(&checked_in_path, generated).expect("update guest-js/bindings.ts");
        return;
    }

    let checked_in = std::fs::read_to_string(&checked_in_path)
        .expect("guest-js/bindings.ts is missing; run with UPDATE_BINDINGS=1");

    assert_eq!(
        generated, checked_in,
        "guest-js/bindings.ts is stale; run `UPDATE_BINDINGS=1 cargo test --features ts --test bindings` and commit the result"
    );
}
