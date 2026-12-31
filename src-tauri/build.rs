fn main() {
    // Only the resource compiler needs the external MinGW tools.
    // Keep its GCC out of rustc's linker search path.
    #[cfg(target_env = "gnu")]
    if let Some(bin) = std::env::var_os("LINKPLAY_RESOURCE_BIN") {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let paths =
            std::iter::once(std::path::PathBuf::from(bin)).chain(std::env::split_paths(&path));
        std::env::set_var("PATH", std::env::join_paths(paths).unwrap());
    }
    tauri_build::build()
}
