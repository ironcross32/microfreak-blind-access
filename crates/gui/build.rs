//! Embeds the Windows application manifest: common controls v6 (which
//! wxWidgets requires), per-monitor DPI awareness and UTF-8.
fn main() {
    if std::env::var("TARGET").unwrap_or_default().contains("windows") {
        use embed_manifest::manifest::{ActiveCodePage, DpiAwareness, SupportedOS::*};
        let manifest = embed_manifest::new_manifest("MicroFreakBlindAccess.Window")
            .supported_os(Windows7..=Windows10)
            .active_code_page(ActiveCodePage::Utf8)
            .dpi_awareness(DpiAwareness::PerMonitorV2);
        if let Err(e) = embed_manifest::embed_manifest(manifest) {
            panic!("could not embed the Windows manifest: {e}");
        }
    }
    println!("cargo:rerun-if-changed=build.rs");
}
