#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    #[cfg(feature = "desktop")]
    douyin_agent_desktop_lib::run();

    #[cfg(not(feature = "desktop"))]
    {
        eprintln!("当前以 --no-default-features 模式编译，未启用 Tauri 桌面外壳。");
    }
}
