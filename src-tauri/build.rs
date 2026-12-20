fn main() {
    // MinGW 自动导出所有 Rust 符号会超过 Windows DLL 的序号上限。
    if std::env::var("TARGET").is_ok_and(|t| t.ends_with("windows-gnu")) {
        println!("cargo:rustc-cdylib-link-arg=-Wl,--exclude-all-symbols");
    }
    #[cfg(feature = "desktop")]
    {
        tauri_build::build();
    }
}
