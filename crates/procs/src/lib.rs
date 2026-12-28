//! 動いているプログラムの一覧と、それぞれが使っているメモリ、閉じ方（Windows）。
//! 何を閉じてよいかは lisorizon-core の memory_reclaim が決める。ここは OS から読むことと、頼まれたものを閉じることだけ。
//! 管理者の権限は使わない。ほかの利用者やサービスのプログラムは、ownedByUser が false になり、閉じる候補にならない。
//! Windows 以外では何も読まない（一覧は空）。

/// 動いているプログラム 1 つの様子
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ProcInfo {
    pub pid: u32,
    pub parent: u32,
    /// 実行ファイルの名前（chrome.exe など）
    pub name: String,
    /// 実行ファイルの場所（読めなければ空）
    pub path: String,
    /// いまの利用者のプログラムか
    pub owned_by_user: bool,
    /// 使っているメモリ（GB。ワーキングセット）
    pub footprint_gb: f64,
    /// タスクバーに出る窓を持っている（ふつうのアプリ）
    pub has_window: bool,
}

#[cfg(windows)]
mod imp {
    use super::ProcInfo;
    use std::collections::HashSet;
    use std::ffi::c_void;
    use windows::core::{Interface, BOOL, PWSTR};
    use windows::Win32::Media::Audio::{
        eMultimedia, eRender, AudioSessionStateActive, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator, MMDeviceEnumerator,
    };
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED};
    use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, HWND, LPARAM, WPARAM};
    use windows::Win32::Security::{EqualSid, GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
    use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows::Win32::System::Threading::{
        GetCurrentProcess, GetExitCodeProcess, GetProcessTimes, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW, TerminateProcess, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetForegroundWindow, GetWindow, GetWindowLongW, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, GWL_EXSTYLE, GW_OWNER, WM_CLOSE,
        WS_EX_TOOLWINDOW,
    };

    const GB: f64 = 1_073_741_824.0;
    const STILL_ACTIVE: u32 = 259;

    struct Handle(HANDLE);
    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    fn open(pid: u32, access: windows::Win32::System::Threading::PROCESS_ACCESS_RIGHTS) -> Option<Handle> {
        unsafe { OpenProcess(access, false, pid).ok().map(Handle) }
    }

    /// トークンの利用者（SID）を、比べられるように読む
    fn token_user(process: HANDLE) -> Option<Vec<u8>> {
        unsafe {
            let mut token = HANDLE::default();
            OpenProcessToken(process, TOKEN_QUERY, &mut token).ok()?;
            let token = Handle(token);
            let mut len = 0u32;
            let _ = GetTokenInformation(token.0, TokenUser, None, 0, &mut len);
            if len == 0 {
                return None;
            }
            let mut buf = vec![0u8; len as usize];
            GetTokenInformation(token.0, TokenUser, Some(buf.as_mut_ptr() as *mut c_void), len, &mut len).ok()?;
            Some(buf)
        }
    }

    fn same_user(a: &[u8], b: &[u8]) -> bool {
        unsafe {
            let ua = &*(a.as_ptr() as *const TOKEN_USER);
            let ub = &*(b.as_ptr() as *const TOKEN_USER);
            EqualSid(ua.User.Sid, ub.User.Sid).is_ok()
        }
    }

    pub fn path(pid: u32) -> Option<String> {
        let h = open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
        let mut buf = vec![0u16; 1024];
        let mut size = buf.len() as u32;
        unsafe { QueryFullProcessImageNameW(h.0, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut size).ok()? };
        Some(String::from_utf16_lossy(&buf[..size as usize]))
    }

    /// 窓（見えていて、ほかの窓の持ち物でなく、道具の窓でないもの）を持っているプログラム
    fn window_owners() -> HashSet<u32> {
        unsafe extern "system" fn each(hwnd: HWND, data: LPARAM) -> BOOL {
            let set = &mut *(data.0 as *mut HashSet<u32>);
            if IsWindowVisible(hwnd).as_bool()
                && GetWindow(hwnd, GW_OWNER).map(|o| o.is_invalid()).unwrap_or(true)
                && (GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0) == 0
            {
                let mut pid = 0u32;
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                if pid != 0 {
                    set.insert(pid);
                }
            }
            BOOL(1)
        }
        let mut set = HashSet::new();
        unsafe {
            let _ = EnumWindows(Some(each), LPARAM(&mut set as *mut _ as isize));
        }
        set
    }

    pub fn list() -> Vec<ProcInfo> {
        let me = unsafe { token_user(GetCurrentProcess()) };
        let windows = window_owners();
        let mut out = vec![];
        unsafe {
            let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
            let snap = Handle(snap);
            let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
            if Process32FirstW(snap.0, &mut e).is_err() {
                return out;
            }
            loop {
                let pid = e.th32ProcessID;
                let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
                let name = String::from_utf16_lossy(&e.szExeFile[..len]);
                let mut info = ProcInfo { pid, parent: e.th32ParentProcessID, name, has_window: windows.contains(&pid), ..Default::default() };
                if let Some(h) = open(pid, PROCESS_QUERY_LIMITED_INFORMATION) {
                    info.owned_by_user = match (&me, token_user(h.0)) {
                        (Some(a), Some(b)) => same_user(a, &b),
                        _ => false,
                    };
                    if info.owned_by_user {
                        let mut pmc = PROCESS_MEMORY_COUNTERS::default();
                        if GetProcessMemoryInfo(h.0, &mut pmc, std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32).is_ok() {
                            info.footprint_gb = pmc.WorkingSetSize as f64 / GB;
                        }
                        info.path = path(pid).unwrap_or_default();
                    }
                }
                out.push(info);
                if Process32NextW(snap.0, &mut e).is_err() {
                    break;
                }
            }
        }
        out
    }

    /// 確保しているメモリ（GB。ページファイルに出た分も含む）
    pub fn committed_gb(pid: u32) -> Option<f64> {
        let h = open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
        let mut pmc = PROCESS_MEMORY_COUNTERS::default();
        unsafe { GetProcessMemoryInfo(h.0, &mut pmc, std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32) }.ok()?;
        Some(pmc.PagefileUsage as f64 / GB)
    }

    /// 使った CPU の時間（秒）
    pub fn cpu_seconds(pid: u32) -> Option<f64> {
        let h = open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
        let (mut a, mut b, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
        unsafe { GetProcessTimes(h.0, &mut a, &mut b, &mut kernel, &mut user) }.ok()?;
        let seconds = |t: FILETIME| ((t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64) as f64 / 1e7;
        Some(seconds(kernel) + seconds(user))
    }

    /// いま音を出しているもの（音楽・動画・通話）。読めなければ空
    pub fn playing_pids() -> Vec<u32> {
        unsafe fn read() -> windows::core::Result<Vec<u32>> {
            let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let manager: IAudioSessionManager2 = devices.GetDefaultAudioEndpoint(eRender, eMultimedia)?.Activate(CLSCTX_ALL, None)?;
            let sessions = manager.GetSessionEnumerator()?;
            let mut out = vec![];
            for i in 0..sessions.GetCount()? {
                let Ok(c) = sessions.GetSession(i) else { continue };
                if c.GetState() == Ok(AudioSessionStateActive) {
                    if let Ok(pid) = c.cast::<IAudioSessionControl2>().and_then(|c| c.GetProcessId()) {
                        out.push(pid);
                    }
                }
            }
            Ok(out)
        }
        // COM の用意はスレッドごとに要るので、専用のスレッドで読む
        std::thread::spawn(|| unsafe {
            if CoInitializeEx(None, COINIT_MULTITHREADED).is_err() {
                return vec![];
            }
            let found = read().unwrap_or_default();
            CoUninitialize();
            found
        })
        .join()
        .unwrap_or_default()
    }

    pub fn foreground_pid() -> Option<u32> {
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.is_invalid() {
                return None;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            (pid != 0).then_some(pid)
        }
    }

    pub fn is_running(pid: u32, expected_path: &str) -> bool {
        let Some(h) = open(pid, PROCESS_QUERY_LIMITED_INFORMATION) else { return false };
        let mut code = 0u32;
        let alive = unsafe { GetExitCodeProcess(h.0, &mut code).is_ok() } && code == STILL_ACTIVE;
        alive && path(pid).is_some_and(|p| p.eq_ignore_ascii_case(expected_path))
    }

    /// 窓を閉じるよう頼む（ふつうの終了。保存していない書類があれば、アプリがたずねる）。窓が無ければ false
    pub fn ask_to_close(pid: u32) -> bool {
        unsafe extern "system" fn each(hwnd: HWND, data: LPARAM) -> BOOL {
            let (want, sent) = &mut *(data.0 as *mut (u32, bool));
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == *want && IsWindowVisible(hwnd).as_bool() && GetWindow(hwnd, GW_OWNER).map(|o| o.is_invalid()).unwrap_or(true) {
                if PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)).is_ok() {
                    *sent = true;
                }
            }
            BOOL(1)
        }
        let mut data = (pid, false);
        unsafe {
            let _ = EnumWindows(Some(each), LPARAM(&mut data as *mut _ as isize));
        }
        data.1
    }

    /// 強制終了（閉じてよい一覧に登録したものだけに使う）
    pub fn terminate(pid: u32) -> bool {
        let Some(h) = open(pid, PROCESS_TERMINATE) else { return false };
        unsafe { TerminateProcess(h.0, 1).is_ok() }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::ProcInfo;
    pub fn list() -> Vec<ProcInfo> {
        vec![]
    }
    pub fn path(_pid: u32) -> Option<String> {
        None
    }
    pub fn cpu_seconds(_pid: u32) -> Option<f64> {
        None
    }
    pub fn committed_gb(_pid: u32) -> Option<f64> {
        None
    }
    pub fn playing_pids() -> Vec<u32> {
        vec![]
    }
    pub fn foreground_pid() -> Option<u32> {
        None
    }
    pub fn is_running(_pid: u32, _path: &str) -> bool {
        false
    }
    pub fn ask_to_close(_pid: u32) -> bool {
        false
    }
    pub fn terminate(_pid: u32) -> bool {
        false
    }
}

pub use imp::{committed_gb, cpu_seconds, playing_pids, ask_to_close, foreground_pid, is_running, list, path, terminate};

/// pid ファイルに書かれた番号（読めなければ None）
pub fn pid_from_file(file: &str) -> Option<u32> {
    std::fs::read_to_string(file).ok()?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_pid_files() {
        let dir = std::env::temp_dir().join(format!("lisorizon-procs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.pid");
        std::fs::write(&f, "1234\n").unwrap();
        assert_eq!(super::pid_from_file(f.to_str().unwrap()), Some(1234));
        std::fs::write(&f, "x").unwrap();
        assert_eq!(super::pid_from_file(f.to_str().unwrap()), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
