fn main() {
    #[cfg(windows)]
    {
        // embed the app icon into the executable so explorer, the taskbar
        // fallback and installers show our icon instead of a generic one
        let mut res = winres::WindowsResource::new();
        res.set_icon("assets/app.ico");
        // Task Manager and the taskbar show these. The default is the crate name.
        res.set("FileDescription", "Podscope");
        res.set("ProductName", "Podscope");

        // Stamp a build-unique numeric file version. Windows Installer refuses
        // to overwrite an installed file whose version is "equal", and the crate
        // version (0.1.0) never changes between rebuilds - so without this every
        // rebuilt MSI would leave the stale exe in place (the install log shows
        // "Won't Overwrite; Existing file is of an equal version"). winres packs
        // MAJOR<<48 | MINOR<<32 | PATCH<<16 | RELEASE and defaults RELEASE to 0;
        // we keep MAJOR.MINOR.PATCH from Cargo and pack the current unix time
        // (mod 2^16) into the low RELEASE field so each rebuild compares newer.
        // The displayed FileVersion/ProductVersion strings stay the crate version.
        let num = |key: &str| -> u64 {
            std::env::var(key)
                .ok()
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(0)
        };
        let build: u64 = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() % 65_536)
            .unwrap_or(0);
        let version = (num("CARGO_PKG_VERSION_MAJOR") << 48)
            | (num("CARGO_PKG_VERSION_MINOR") << 32)
            | (num("CARGO_PKG_VERSION_PATCH") << 16)
            | build;
        res.set_version_info(winres::VersionInfo::FILEVERSION, version);
        res.set_version_info(winres::VersionInfo::PRODUCTVERSION, version);

        res.compile().expect("failed to compile Windows resources");
    }
}
