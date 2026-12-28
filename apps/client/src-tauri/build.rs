/// What the pages may ask for. Which one may ask for what is in `capabilities`.
const COMMANDS: &[&str] = &[
    "watch",
    "new_code",
    "go_back",
    "accept",
    "reject",
    "finish",
    "watch_notice",
];

fn main() {
    // Tauri embeds the pages, and does not compile without their folder. It is
    // made here so that checking the Rust code does not need npm.
    let pages = std::path::Path::new("../dist");
    println!("cargo:rerun-if-changed=../dist");
    if !pages.join("index.html").exists() {
        std::fs::create_dir_all(pages).expect("cannot create dist");
        println!("cargo:warning=no pages to show: run `npm run build` in apps/client");
    }
    // The address of the server, see `server.rs`.
    println!("cargo:rerun-if-env-changed=NX_SERVER");
    let commands = tauri_build::AppManifest::new().commands(COMMANDS);
    // It must open on a PC where nobody has installed anything. Not in
    // `tauri.conf.json`: versions of the command line of Tauri that are still
    // about do not know it there.
    let windows = tauri_build::WindowsAttributes::new().static_vc_runtime(true);
    let attributes = tauri_build::Attributes::new()
        .app_manifest(commands)
        .windows_attributes(windows);
    tauri_build::try_build(attributes).expect("cannot prepare the application");
}
