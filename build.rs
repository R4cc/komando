// Embed the app icon as resource #1, which Explorer, shortcuts, the window and the
// notification area use.
fn main() {
    // Komando's UI runs on the main thread, which Windows gives 1 MiB of stack unless the
    // executable asks for more. Laying out a deep window can need more than that, and running
    // out ends the process without a panic or a line in the log. Zed asks for 8 MiB too.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/STACK:8388608");
        // Delay-load DLLs that aren't needed at startup (UI Automation, Winsock, Schannel, WinRT fallback,
        // GDI+, ICU, common controls and the like): fewer static imports cut pre-`main` loader work and idle
        // memory. Startup-critical DLLs (Direct3D, DirectWrite, OLE) stay in Windows' parallel loader, and
        // dbghelp stays too: the crash reporter must not load a DLL while the process is crashing.
        println!("cargo:rustc-link-arg-bins=delayimp.lib");
        println!("cargo:rustc-link-arg-bins=/IGNORE:4199");
        for dll in [
            "api-ms-win-core-winrt-error-l1-1-0.dll",
            "api-ms-win-core-winrt-l1-1-0.dll",
            "comctl32.dll",
            "dnsapi.dll",
            "gdiplus.dll",
            "icuuc.dll",
            "ncrypt.dll",
            "oleaut32.dll",
            "secur32.dll",
            "uiautomationcore.dll",
            "userenv.dll",
            "winmm.dll",
            "ws2_32.dll",
        ] {
            println!("cargo:rustc-link-arg-bins=/DELAYLOAD:{dll}");
        }
    }
    println!("cargo:rerun-if-changed=assets/icon.ico");
    #[cfg(windows)]
    {
        if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
            let mut res = winresource::WindowsResource::new();
            res.set_icon("assets/icon.ico");
            res.set("ProductName", "Komando");
            res.set("FileDescription", "Komando");
            res.compile().expect("embedding Windows resources");
        }
    }
}
