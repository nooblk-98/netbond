//! The netbond window: connect, disconnect and watch every connection.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod settings;

fn main() -> eframe::Result {
    // The tunnel adapter and routes need administrator rights. Ask once, here,
    // by starting this program again elevated.
    #[cfg(windows)]
    let admin = elevation::ensure();
    #[cfg(not(windows))]
    let admin = true;

    let icon = eframe::egui::IconData {
        rgba: include_bytes!("icon.rgba").to_vec(),
        width: 64,
        height: 64,
    };
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("netbond")
            .with_inner_size([540.0, 740.0])
            .with_min_inner_size([460.0, 540.0])
            .with_icon(icon),
        ..Default::default()
    };
    eframe::run_native(
        "netbond",
        options,
        Box::new(move |_| {
            Ok(Box::new(if std::env::args().any(|a| a == "--demo") {
                app::App::demo(admin)
            } else {
                app::App::new(admin).connect_at_start(std::env::args().any(|a| a == "--connect"))
            }))
        }),
    )
}

#[cfg(windows)]
mod elevation {
    use std::os::windows::ffi::OsStrExt;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    fn is_elevated() -> bool {
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: plain Win32 calls with valid pointers to local variables.
        unsafe {
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return false;
            }
            let mut info = TOKEN_ELEVATION { TokenIsElevated: 0 };
            let mut size = 0u32;
            let ok = GetTokenInformation(
                token,
                TokenElevation,
                (&raw mut info).cast(),
                size_of::<TOKEN_ELEVATION>() as u32,
                &mut size,
            );
            CloseHandle(token);
            ok != 0 && info.TokenIsElevated != 0
        }
    }

    fn wide(text: &std::ffi::OsStr) -> Vec<u16> {
        text.encode_wide().chain(Some(0)).collect()
    }

    /// Returns whether we run as administrator. If not, starts an elevated copy
    /// and exits this one. `--no-elevate` skips all of this.
    pub fn ensure() -> bool {
        if is_elevated() {
            return true;
        }
        if std::env::args().any(|a| a == "--no-elevate") {
            return false;
        }
        let Ok(exe) = std::env::current_exe() else {
            return false;
        };
        let verb = wide("runas".as_ref());
        let file = wide(exe.as_os_str());
        // SAFETY: both strings are NUL-terminated and outlive the call.
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if result as usize > 32 {
            std::process::exit(0);
        }
        // The user said no to the prompt: keep running, but say what is missing.
        false
    }
}
