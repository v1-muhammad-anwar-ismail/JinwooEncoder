/// Action executed automatically when the entire encode queue finishes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WhenDoneAction {
    #[default]
    DoNothing,
    Shutdown,
    Sleep,
    Hibernate,
    LockSystem,
    LogOff,
    QuitApp,
}

impl WhenDoneAction {
    pub const ALL: [WhenDoneAction; 7] = [
        WhenDoneAction::DoNothing,
        WhenDoneAction::Shutdown,
        WhenDoneAction::Sleep,
        WhenDoneAction::Hibernate,
        WhenDoneAction::LockSystem,
        WhenDoneAction::LogOff,
        WhenDoneAction::QuitApp,
    ];

    pub fn label(self) -> &'static str {
        match self {
            WhenDoneAction::DoNothing => "Do nothing",
            WhenDoneAction::Shutdown => "Shutdown",
            WhenDoneAction::Sleep => "Sleep",
            WhenDoneAction::Hibernate => "Hibernate",
            WhenDoneAction::LockSystem => "Lock System",
            WhenDoneAction::LogOff => "Log off",
            WhenDoneAction::QuitApp => "Quit JinwooEncoder",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            WhenDoneAction::DoNothing => "Tidak melakukan apa-apa setelah selesai.",
            WhenDoneAction::Shutdown => "Mematikan laptop (Shutdown) otomatis.",
            WhenDoneAction::Sleep => "Masuk mode tidur (Sleep) otomatis.",
            WhenDoneAction::Hibernate => "Masuk mode Hibernate otomatis.",
            WhenDoneAction::LockSystem => "Mengunci layar sistem (Lock System).",
            WhenDoneAction::LogOff => "Keluar dari sesi login (Log off).",
            WhenDoneAction::QuitApp => "Menutup aplikasi JinwooEncoder otomatis.",
        }
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod imp {
    use std::ffi::c_void;
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    use super::WhenDoneAction;

    type Handle = *mut c_void;
    type NtStatus = i32;
    type Bool = i32;

    const PROCESS_SUSPEND_RESUME: u32 = 0x0800;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const EWX_LOGOFF: u32 = 0;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(
            dw_desired_access: u32,
            b_inherit_handle: Bool,
            dw_process_id: u32,
        ) -> Handle;
        fn CloseHandle(h_object: Handle) -> Bool;
    }

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtSuspendProcess(process_handle: Handle) -> NtStatus;
        fn NtResumeProcess(process_handle: Handle) -> NtStatus;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn LockWorkStation() -> Bool;
        fn ExitWindowsEx(u_flags: u32, dw_reason: u32) -> Bool;
    }

    #[link(name = "powrprof")]
    unsafe extern "system" {
        fn SetSuspendState(hibernate: u8, force: u8, disable_wake_event: u8) -> u8;
    }

    pub fn suspend_pid(pid: u32) -> Result<(), String> {
        // Safety: opens process with PROCESS_SUSPEND_RESUME, suspends threads via ntdll, and closes handle.
        unsafe {
            let handle = OpenProcess(PROCESS_SUSPEND_RESUME, 0, pid);
            if handle.is_null() {
                return Err(format!("Gagal membuka proses PID {} untuk pause.", pid));
            }
            let status = NtSuspendProcess(handle);
            CloseHandle(handle);
            if status < 0 {
                return Err(format!(
                    "NtSuspendProcess gagal (status 0x{:08X}).",
                    status as u32
                ));
            }
            Ok(())
        }
    }

    pub fn resume_pid(pid: u32) -> Result<(), String> {
        // Safety: opens process with PROCESS_SUSPEND_RESUME, resumes threads via ntdll, and closes handle.
        unsafe {
            let handle = OpenProcess(PROCESS_SUSPEND_RESUME, 0, pid);
            if handle.is_null() {
                return Err(format!("Gagal membuka proses PID {} untuk resume.", pid));
            }
            let status = NtResumeProcess(handle);
            CloseHandle(handle);
            if status < 0 {
                return Err(format!(
                    "NtResumeProcess gagal (status 0x{:08X}).",
                    status as u32
                ));
            }
            Ok(())
        }
    }

    pub fn execute_system_when_done(action: WhenDoneAction) -> Result<(), String> {
        match action {
            WhenDoneAction::DoNothing | WhenDoneAction::QuitApp => Ok(()),
            WhenDoneAction::Shutdown => {
                let status = Command::new("shutdown")
                    .args(["/s", "/t", "0"])
                    .creation_flags(CREATE_NO_WINDOW)
                    .status()
                    .map_err(|e| format!("Gagal menjalankan perintah Shutdown: {}", e))?;
                if !status.success() {
                    return Err(format!(
                        "Perintah shutdown.exe keluar dengan status {}.",
                        status
                    ));
                }
                Ok(())
            }
            WhenDoneAction::Sleep => {
                // Safety: SetSuspendState(0, 0, 0) puts Windows into Sleep without forcing hibernate.
                let ok = unsafe { SetSuspendState(0, 0, 0) };
                if ok == 0 {
                    return Err("Gagal mengaktifkan mode Sleep Windows.".into());
                }
                Ok(())
            }
            WhenDoneAction::Hibernate => {
                // Safety: SetSuspendState(1, 0, 0) requests Windows Hibernate.
                let ok = unsafe { SetSuspendState(1, 0, 0) };
                if ok == 0 {
                    return Err(
                        "Gagal mengaktifkan mode Hibernate (pastikan Hibernate aktif di Windows)."
                            .into(),
                    );
                }
                Ok(())
            }
            WhenDoneAction::LockSystem => {
                // Safety: LockWorkStation locks the interactive user session.
                let ok = unsafe { LockWorkStation() };
                if ok == 0 {
                    return Err("Gagal mengunci sesi Windows (LockWorkStation).".into());
                }
                Ok(())
            }
            WhenDoneAction::LogOff => {
                // Safety: ExitWindowsEx(EWX_LOGOFF, 0) signs out the current user session.
                let ok = unsafe { ExitWindowsEx(EWX_LOGOFF, 0) };
                if ok == 0 {
                    return Err("Gagal menjalankan Log off sesi Windows.".into());
                }
                Ok(())
            }
        }
    }
}

#[cfg(all(not(windows), unix))]
mod imp {
    use std::process::Command;

    use super::WhenDoneAction;

    fn run_first_ok(candidates: &[(&str, &[&str])]) -> Result<(), String> {
        let mut last_err = String::new();
        for (bin, args) in candidates {
            match Command::new(bin).args(*args).status() {
                Ok(status) if status.success() => return Ok(()),
                Ok(status) => {
                    last_err = format!("{} {:?} keluar dengan status {}", bin, args, status);
                }
                Err(e) => {
                    last_err = format!("{}: {}", bin, e);
                }
            }
        }
        Err(last_err)
    }

    pub fn suspend_pid(pid: u32) -> Result<(), String> {
        let status = Command::new("kill")
            .args(["-STOP", &pid.to_string()])
            .status()
            .map_err(|e| format!("Gagal menjalankan kill -STOP {}: {}", pid, e))?;
        if !status.success() {
            return Err(format!(
                "kill -STOP {} gagal dengan status {}.",
                pid, status
            ));
        }
        Ok(())
    }

    pub fn resume_pid(pid: u32) -> Result<(), String> {
        let status = Command::new("kill")
            .args(["-CONT", &pid.to_string()])
            .status()
            .map_err(|e| format!("Gagal menjalankan kill -CONT {}: {}", pid, e))?;
        if !status.success() {
            return Err(format!(
                "kill -CONT {} gagal dengan status {}.",
                pid, status
            ));
        }
        Ok(())
    }

    pub fn execute_system_when_done(action: WhenDoneAction) -> Result<(), String> {
        if !cfg!(target_os = "linux") {
            return match action {
                WhenDoneAction::DoNothing | WhenDoneAction::QuitApp => Ok(()),
                other => Err(format!(
                    "Aksi '{}' hanya didukung penuh di Windows dan Linux.",
                    other.label()
                )),
            };
        }

        match action {
            WhenDoneAction::DoNothing | WhenDoneAction::QuitApp => Ok(()),
            WhenDoneAction::Shutdown => run_first_ok(&[
                ("systemctl", &["poweroff"]),
                ("loginctl", &["poweroff"]),
                ("poweroff", &[]),
            ])
            .map_err(|e| format!("Gagal menjalankan Shutdown Linux ({}).", e)),
            WhenDoneAction::Sleep => {
                run_first_ok(&[("systemctl", &["suspend"]), ("loginctl", &["suspend"])])
                    .map_err(|e| format!("Gagal mengaktifkan mode Sleep Linux ({}).", e))
            }
            WhenDoneAction::Hibernate => run_first_ok(&[
                ("systemctl", &["hibernate"]),
                ("loginctl", &["hibernate"]),
            ])
            .map_err(|e| {
                format!(
                    "Gagal mengaktifkan mode Hibernate Linux (pastikan swap/hibernate aktif): {}",
                    e
                )
            }),
            WhenDoneAction::LockSystem => run_first_ok(&[
                ("loginctl", &["lock-session"]),
                ("xdg-screensaver", &["lock"]),
                ("gnome-screensaver-command", &["-l"]),
            ])
            .map_err(|e| format!("Gagal mengunci layar Linux ({}).", e)),
            WhenDoneAction::LogOff => {
                if let Ok(sid) = std::env::var("XDG_SESSION_ID") {
                    let sid_trim = sid.trim();
                    if !sid_trim.is_empty() {
                        if let Ok(st) = Command::new("loginctl")
                            .args(["terminate-session", sid_trim])
                            .status()
                        {
                            if st.success() {
                                return Ok(());
                            }
                        }
                    }
                }
                run_first_ok(&[
                    ("gnome-session-quit", &["--logout", "--no-prompt"]),
                    ("qdbus", &["org.kde.Shutdown", "/Shutdown", "logout"]),
                    ("xfce4-session-logout", &["--logout"]),
                ])
                .map_err(|e| format!("Gagal menjalankan Log off Linux ({}).", e))
            }
        }
    }
}

#[cfg(not(any(windows, unix)))]
mod imp {
    use super::WhenDoneAction;

    pub fn suspend_pid(_pid: u32) -> Result<(), String> {
        Err("Pause proses tidak didukung di OS ini.".into())
    }

    pub fn resume_pid(_pid: u32) -> Result<(), String> {
        Err("Resume proses tidak didukung di OS ini.".into())
    }

    pub fn execute_system_when_done(action: WhenDoneAction) -> Result<(), String> {
        match action {
            WhenDoneAction::DoNothing | WhenDoneAction::QuitApp => Ok(()),
            other => Err(format!(
                "Aksi '{}' tidak didukung di OS ini.",
                other.label()
            )),
        }
    }
}

pub use imp::{execute_system_when_done, resume_pid, suspend_pid};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn when_done_default_is_do_nothing() {
        assert_eq!(WhenDoneAction::default(), WhenDoneAction::DoNothing);
        assert_eq!(WhenDoneAction::DoNothing.label(), "Do nothing");
        assert_eq!(WhenDoneAction::Shutdown.label(), "Shutdown");
        assert_eq!(WhenDoneAction::ALL.len(), 7);
    }

    #[test]
    fn when_done_noop_actions_succeed() {
        assert!(execute_system_when_done(WhenDoneAction::DoNothing).is_ok());
        assert!(execute_system_when_done(WhenDoneAction::QuitApp).is_ok());
    }
}
