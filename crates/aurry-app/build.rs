fn main() {
    #[cfg(target_os = "windows")]
    {
        // Note: `gpui-pre` already embeds Windows `RT_MANIFEST` (PerMonitorV2 HiDPI + SegmentHeap + Common-Controls v6).
        // We only embed our application icon here to avoid CVT1100 duplicate MANIFEST resource errors.
        let win_dir = std::path::Path::new("assets/windows");
        let icon_dir = std::path::Path::new("assets/icons");
        let rc_file = win_dir.join("aurry.rc");
        let ico_file = icon_dir.join("aurry.ico");

        println!("cargo:rerun-if-changed={}", rc_file.display());
        println!("cargo:rerun-if-changed={}", ico_file.display());

        embed_resource::compile(rc_file, embed_resource::ParamsIncludeDirs([win_dir, icon_dir]))
            .manifest_optional()
            .expect("无法嵌入 Windows 应用图标资源");
    }
}
