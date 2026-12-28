/// What the page may ask for. Which window may is in `capabilities`.
const COMMANDS: &[&str] = &[
    "watch",
    "has_key",
    "set_key",
    "connect",
    "send_offer",
    "connected",
    "lost",
    "image_focus",
    "finish",
    "closed",
];

fn main() {
    // Tauri embeds the pages, and does not compile without their folder. It is
    // made here so that checking the Rust code does not need npm.
    let pages = std::path::Path::new("../dist");
    println!("cargo:rerun-if-changed=../dist");
    if !pages.join("index.html").exists() {
        std::fs::create_dir_all(pages).expect("cannot create dist");
        println!("cargo:warning=no pages to show: run `npm run build` in apps/technician");
    }
    let commands = tauri_build::AppManifest::new().commands(COMMANDS);
    // It must open on a PC where nobody has installed anything, see the same
    // file of the client's application.
    let windows = tauri_build::WindowsAttributes::new().static_vc_runtime(true);
    let attributes = tauri_build::Attributes::new()
        .app_manifest(commands)
        .windows_attributes(windows);
    tauri_build::try_build(attributes).expect("cannot prepare the application");
}
