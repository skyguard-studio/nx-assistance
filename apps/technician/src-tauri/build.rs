fn main() {
    // Tauri embeds the pages, and does not compile without their folder. It is
    // made here so that checking the Rust code does not need npm.
    let pages = std::path::Path::new("../dist");
    println!("cargo:rerun-if-changed=../dist");
    if !pages.join("index.html").exists() {
        std::fs::create_dir_all(pages).expect("cannot create dist");
        println!("cargo:warning=no pages to show: run `npm run build` in apps/technician");
    }
    tauri_build::build();
}
