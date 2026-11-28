fn main() {
    // Every command of the app gets an `allow-` permission, and a page may call only the commands
    // its window's capability lists (capabilities/default.json): without this manifest any local
    // page of any window could call them all. The list is the shared contract's, so it cannot
    // drift from the commands the app registers.
    let commands: Vec<&'static str> = mostik_ipc::cmd::ALL.iter().map(|c| c.name).collect();
    let commands: &'static [&'static str] = Box::leak(commands.into_boxed_slice());
    tauri_build::try_build(
        tauri_build::Attributes::new().app_manifest(tauri_build::AppManifest::new().commands(commands)),
    )
    .expect("failed to run tauri-build");
}
