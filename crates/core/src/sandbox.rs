//! コマンドを囲い（Windows の AppContainer）の中で動かす。
//! - 書き込めるのは作業フォルダと、囲い専用の一時フォルダだけ
//! - 読めるのは作業フォルダと、Windows とアプリの入ったフォルダ（Program Files など）だけ。利用者のほかのファイルは読めない
//! - ネットは設定でオンにしたときだけ。オンでも、この PC の中の受け口（lisorizon の API など）にはつながらない
//! - 時間を過ぎたら、コマンドが起こしたプログラムもまとめて止める

use std::path::Path;

#[derive(Clone, Debug)]
pub struct RunResult {
    pub output: String,
    pub status: i64,
    pub timed_out: bool,
}

/// 長すぎる出力は、頭と終わりを残す
pub(crate) struct Buffer {
    data: Vec<u8>,
    dropped: usize,
    limit: usize,
}

impl Buffer {
    pub(crate) fn new(limit: usize) -> Self {
        Buffer { data: vec![], dropped: 0, limit }
    }
    pub(crate) fn append(&mut self, d: &[u8]) {
        self.data.extend_from_slice(d);
        if self.data.len() > self.limit * 2 {
            self.dropped += self.data.len() - self.limit;
            let half = self.limit / 2;
            let tail = self.data[self.data.len() - half..].to_vec();
            self.data.truncate(half);
            self.data.extend(tail);
        }
    }
    pub(crate) fn text(&self) -> String {
        let s = crate::tools::files::access::decode_text(&self.data);
        if self.dropped > 0 { format!("{s}\n…({} bytes of output omitted)", self.dropped) } else { s }
    }
}

/// PowerShell に渡す前置き（出力を UTF-8 にし、色や確認を出さない）
/// - dir：作業フォルダ（囲いの中では PowerShell が自分で移れないことがあるので、はじめに移る）
pub fn powershell_script(command: &str, dir: &Path) -> String {
    let dir = dir.display().to_string().replace('\'', "''");
    format!(
        "$ProgressPreference='SilentlyContinue'; $ErrorActionPreference='Continue'; [Console]::OutputEncoding=[System.Text.Encoding]::UTF8; $OutputEncoding=[System.Text.Encoding]::UTF8; try {{ Set-Location -LiteralPath '{dir}' -ErrorAction Stop }} catch {{ $null = New-PSDrive -Name Work -PSProvider FileSystem -Root '{dir}' -Scope Global; Set-Location Work: }}; {command}"
    )
}

#[cfg(windows)]
pub use win::run;

#[cfg(not(windows))]
pub async fn run(_command: &str, _dir: &Path, _network: bool, _timeout: u64, _max_output: usize) -> anyhow::Result<RunResult> {
    anyhow::bail!("the sandbox works only on Windows")
}

#[cfg(windows)]
mod win {
    use super::*;
    use anyhow::{anyhow, Context};
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;
    use std::sync::Arc;
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::*;
    use windows::Win32::Security::Authorization::*;
    use windows::Win32::Security::Isolation::*;
    use windows::Win32::Security::*;
    use windows::Win32::Storage::FileSystem::ReadFile;
    use windows::Win32::System::JobObjects::*;
    use windows::Win32::System::Pipes::CreatePipe;
    use windows::Win32::System::Threading::*;

    const CONTAINER: &str = "lisorizon.sandbox";

    fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
        s.as_ref().encode_wide().chain(std::iter::once(0)).collect()
    }

    struct Handle(HANDLE);
    impl Drop for Handle {
        fn drop(&mut self) {
            if !self.0.is_invalid() && !self.0 .0.is_null() {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }
    unsafe impl Send for Handle {}
    unsafe impl Sync for Handle {}

    /// 囲いの SID（無ければ作る）
    struct Container {
        sid: PSID,
    }
    impl Drop for Container {
        fn drop(&mut self) {
            unsafe {
                FreeSid(self.sid);
            }
        }
    }

    fn container() -> anyhow::Result<Container> {
        let name = wide(CONTAINER);
        let display = wide("lisorizon-winX sandbox");
        unsafe {
            match CreateAppContainerProfile(PCWSTR(name.as_ptr()), PCWSTR(display.as_ptr()), PCWSTR(display.as_ptr()), None) {
                Ok(sid) => Ok(Container { sid }),
                Err(_) => {
                    let sid = DeriveAppContainerSidFromAppContainerName(PCWSTR(name.as_ptr())).context("could not prepare the sandbox")?;
                    Ok(Container { sid })
                }
            }
        }
    }

    /// 囲いの一時フォルダ（%LOCALAPPDATA%\Packages\lisorizon.sandbox\AC\Temp）
    fn temp_dir(sid: PSID) -> anyhow::Result<PathBuf> {
        let mut text = PWSTR::null();
        unsafe { ConvertSidToStringSidW(sid, &mut text) }.context("could not read the sandbox id")?;
        let path = unsafe { GetAppContainerFolderPath(PCWSTR(text.0)) };
        unsafe {
            let _ = LocalFree(Some(HLOCAL(text.0 as _)));
        }
        let path = path.context("could not find the sandbox folder")?;
        let s = unsafe { path.to_string() }.unwrap_or_default();
        unsafe { windows::Win32::System::Com::CoTaskMemFree(Some(path.0 as _)) };
        let dir = PathBuf::from(s).join("Temp");
        std::fs::create_dir_all(&dir).ok();
        Ok(dir)
    }

    /// 囲いに、作業フォルダの読み書きを許す（下のフォルダにも引き継ぐ）。すでに許していれば何もしない
    fn grant(dir: &Path, sid: PSID) -> anyhow::Result<()> {
        grant_mask(dir, sid, FILE_ALL_ACCESS_MASK)
    }

    /// 決めた権限を許す
    fn grant_mask(dir: &Path, sid: PSID, mask: u32) -> anyhow::Result<()> {
        let path = wide(dir.as_os_str());
        unsafe {
            let mut dacl: *mut ACL = std::ptr::null_mut();
            let mut sd = PSECURITY_DESCRIPTOR::default();
            let r = GetNamedSecurityInfoW(PCWSTR(path.as_ptr()), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, None, None, Some(&mut dacl), None, &mut sd);
            if r != ERROR_SUCCESS {
                return Err(anyhow!("could not read the folder's permissions ({})", r.0));
            }
            let _free = SdGuard(sd);
            // もう許してあるか
            if !dacl.is_null() {
                let mut info = ACL_SIZE_INFORMATION::default();
                if GetAclInformation(dacl, &mut info as *mut _ as _, std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32, AclSizeInformation).is_ok() {
                    for i in 0..info.AceCount {
                        let mut ace: *mut std::ffi::c_void = std::ptr::null_mut();
                        if GetAce(dacl, i, &mut ace).is_ok() {
                            let header = &*(ace as *const ACE_HEADER);
                            if header.AceType == 0 /* ACCESS_ALLOWED_ACE_TYPE */ {
                                let allowed = &*(ace as *const ACCESS_ALLOWED_ACE);
                                let ace_sid = PSID(&allowed.SidStart as *const u32 as *mut _);
                                if EqualSid(ace_sid, sid).is_ok() && (allowed.Mask & mask) == mask {
                                    return Ok(());
                                }
                            }
                        }
                    }
                }
            }
            let entry = EXPLICIT_ACCESS_W {
                grfAccessPermissions: mask,
                grfAccessMode: GRANT_ACCESS,
                grfInheritance: SUB_CONTAINERS_AND_OBJECTS_INHERIT,
                Trustee: TRUSTEE_W { TrusteeForm: TRUSTEE_IS_SID, TrusteeType: TRUSTEE_IS_WELL_KNOWN_GROUP, ptstrName: PWSTR(sid.0 as _), ..Default::default() },
            };
            let mut new_acl: *mut ACL = std::ptr::null_mut();
            let r = SetEntriesInAclW(Some(&[entry]), Some(dacl), &mut new_acl);
            if r != ERROR_SUCCESS {
                return Err(anyhow!("could not change the folder's permissions ({})", r.0));
            }
            let r = SetNamedSecurityInfoW(PCWSTR(path.as_ptr()), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, None, None, Some(new_acl), None);
            let _ = LocalFree(Some(HLOCAL(new_acl as _)));
            if r != ERROR_SUCCESS {
                return Err(anyhow!("could not let the sandbox use the folder ({})", r.0));
            }
        }
        Ok(())
    }

    /// FILE_ALL_ACCESS
    const FILE_ALL_ACCESS_MASK: u32 = 0x001F_01FF;
    /// FILE_GENERIC_READ | FILE_GENERIC_EXECUTE（読む・動かすだけ）
    const FILE_READ_MASK: u32 = 0x0012_00A9;

    struct SdGuard(PSECURITY_DESCRIPTOR);
    impl Drop for SdGuard {
        fn drop(&mut self) {
            if !self.0 .0.is_null() {
                unsafe {
                    let _ = LocalFree(Some(HLOCAL(self.0 .0)));
                }
            }
        }
    }

    fn capability(sid: &str) -> anyhow::Result<PSID> {
        let w = wide(sid);
        let mut out = PSID::default();
        unsafe { ConvertStringSidToSidW(PCWSTR(w.as_ptr()), &mut out) }.context("bad capability")?;
        Ok(out)
    }

    fn environment(temp: &Path) -> Vec<u16> {
        let mut vars: Vec<(String, String)> = std::env::vars().collect();
        let set = |vars: &mut Vec<(String, String)>, k: &str, v: String| {
            vars.retain(|(n, _)| !n.eq_ignore_ascii_case(k));
            vars.push((k.to_string(), v));
        };
        let t = temp.display().to_string();
        set(&mut vars, "TEMP", t.clone());
        set(&mut vars, "TMP", t);
        set(&mut vars, "TERM", "dumb".into());
        set(&mut vars, "NO_COLOR", "1".into());
        set(&mut vars, "GIT_PAGER", "cat".into());
        set(&mut vars, "PAGER", "cat".into());
        set(&mut vars, "PYTHONIOENCODING", "utf-8".into());
        // 名前の順に並べる（Windows の決まり）
        vars.sort_by(|a, b| a.0.to_uppercase().cmp(&b.0.to_uppercase()));
        let mut block: Vec<u16> = vec![];
        for (k, v) in vars {
            block.extend(OsStr::new(&format!("{k}={v}")).encode_wide());
            block.push(0);
        }
        block.push(0);
        block
    }

    fn quote(arg: &str) -> String {
        if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
            return arg.to_string();
        }
        let mut out = String::from("\"");
        let mut backslashes = 0;
        for c in arg.chars() {
            match c {
                '\\' => backslashes += 1,
                '"' => {
                    out.push_str(&"\\".repeat(backslashes * 2 + 1));
                    out.push('"');
                    backslashes = 0;
                }
                c => {
                    out.push_str(&"\\".repeat(backslashes));
                    out.push(c);
                    backslashes = 0;
                }
            }
        }
        out.push_str(&"\\".repeat(backslashes * 2));
        out.push('"');
        out
    }

    fn powershell() -> PathBuf {
        let root = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("C:\\Windows"));
        root.join("System32").join("WindowsPowerShell").join("v1.0").join("powershell.exe")
    }

    /// 囲いの中で動かし始める。戻り値：プロセス・ジョブ・出力の読み口
    fn spawn(command: &str, dir: &Path, network: bool) -> anyhow::Result<(Handle, Handle, Handle)> {
        // 短い名前（STUDEN~1 など）を長い名前に直す。短い名前を解くには上のフォルダを読む必要があり、囲いの中ではできない
        let long = dunce::canonicalize(dir).with_context(|| format!("the folder {} was not found", dir.display()))?;
        let dir = long.as_path();
        let c = container()?;
        grant(dir, c.sid)?;
        // スキルのスクリプトを動かせるよう、スキルのフォルダは読むだけ許す
        let skills = crate::skills::user_dir();
        if skills.is_dir() {
            let _ = grant_mask(&skills, c.sid, FILE_READ_MASK);
        }
        let temp = temp_dir(c.sid)?;
        let mut caps_sids: Vec<PSID> = vec![];
        if network {
            // internetClient（外へつなぐ）。家のネットワークやこの PC の中にはつながない
            caps_sids.push(capability("S-1-15-3-1")?);
        }
        let mut caps: Vec<SID_AND_ATTRIBUTES> = caps_sids.iter().map(|s| SID_AND_ATTRIBUTES { Sid: *s, Attributes: 0x4 /* SE_GROUP_ENABLED */ }).collect();
        let mut sc = SECURITY_CAPABILITIES {
            AppContainerSid: c.sid,
            Capabilities: if caps.is_empty() { std::ptr::null_mut() } else { caps.as_mut_ptr() },
            CapabilityCount: caps.len() as u32,
            Reserved: 0,
        };

        unsafe {
            // 出力の管（書き口だけを子に渡す）
            let sa = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: std::ptr::null_mut(), bInheritHandle: TRUE };
            let mut read = HANDLE::default();
            let mut write = HANDLE::default();
            CreatePipe(&mut read, &mut write, Some(&sa), 0).context("could not make a pipe")?;
            let read = Handle(read);
            let write = Handle(write);
            windows::Win32::Foundation::SetHandleInformation(read.0, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0)).ok();

            let mut size = 0usize;
            let _ = InitializeProcThreadAttributeList(None, 2, None, &mut size);
            let mut attr_buf = vec![0u8; size];
            let attrs = LPPROC_THREAD_ATTRIBUTE_LIST(attr_buf.as_mut_ptr() as _);
            InitializeProcThreadAttributeList(Some(attrs), 2, None, &mut size).context("attribute list")?;
            UpdateProcThreadAttribute(attrs, 0, PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize, Some(&mut sc as *mut _ as _), std::mem::size_of::<SECURITY_CAPABILITIES>(), None, None)
                .context("security capabilities")?;
            let mut handles = [write.0];
            UpdateProcThreadAttribute(attrs, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize, Some(handles.as_mut_ptr() as _), std::mem::size_of::<HANDLE>(), None, None)
                .context("handle list")?;

            let mut si = STARTUPINFOEXW::default();
            si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
            si.StartupInfo.dwFlags = STARTF_USESTDHANDLES | STARTF_USESHOWWINDOW;
            si.StartupInfo.wShowWindow = 0; // SW_HIDE
            si.StartupInfo.hStdOutput = write.0;
            si.StartupInfo.hStdError = write.0;
            si.StartupInfo.hStdInput = HANDLE::default();
            si.lpAttributeList = attrs;

            let exe = powershell();
            let line = format!(
                "{} -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command {}",
                quote(&exe.display().to_string()),
                quote(&powershell_script(command, dir))
            );
            let mut cmdline = wide(&line);
            let env = environment(&temp);
            let cwd = wide(dir.as_os_str());
            let app = wide(exe.as_os_str());
            let mut pi = PROCESS_INFORMATION::default();
            let created = CreateProcessW(
                PCWSTR(app.as_ptr()),
                Some(PWSTR(cmdline.as_mut_ptr())),
                None,
                None,
                true,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW | CREATE_SUSPENDED,
                Some(env.as_ptr() as _),
                PCWSTR(cwd.as_ptr()),
                &si.StartupInfo,
                &mut pi,
            );
            DeleteProcThreadAttributeList(attrs);
            for s in caps_sids {
                let _ = LocalFree(Some(HLOCAL(s.0)));
            }
            created.context("could not start the command in the sandbox")?;
            let process = Handle(pi.hProcess);
            let thread = Handle(pi.hThread);

            // 起こしたプログラムもまとめて止められるよう、ジョブに入れてから動かす
            let job = Handle(CreateJobObjectW(None, PCWSTR::null()).context("job")?);
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(job.0, JobObjectExtendedLimitInformation, &limits as *const _ as _, std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32).ok();
            AssignProcessToJobObject(job.0, process.0).ok();
            ResumeThread(thread.0);
            drop(write);
            Ok((process, job, read))
        }
    }

    pub async fn run(command: &str, dir: &Path, network: bool, timeout: u64, max_output: usize) -> anyhow::Result<RunResult> {
        let (process, job, read) = spawn(command, dir, network)?;
        let process = Arc::new(process);
        let job = Arc::new(job);
        // 出力を読む
        let reader = tokio::task::spawn_blocking(move || {
            let read = read;
            let mut buf = Buffer::new(max_output);
            let mut chunk = vec![0u8; 16 * 1024];
            loop {
                let mut n = 0u32;
                let ok = unsafe { ReadFile(read.0, Some(&mut chunk), Some(&mut n), None) };
                if ok.is_err() || n == 0 {
                    break;
                }
                buf.append(&chunk[..n as usize]);
            }
            buf
        });
        // 終わるのを待つ（取り消されたら、ジョブごと止める）
        struct Kill(Arc<Handle>);
        impl Drop for Kill {
            fn drop(&mut self) {
                unsafe {
                    let _ = TerminateJobObject(self.0 .0, 1);
                }
            }
        }
        let kill = Kill(job.clone());
        let p = process.clone();
        let waited = tokio::task::spawn_blocking(move || unsafe { WaitForSingleObject(p.0, (timeout * 1000) as u32) }).await?;
        let timed_out = waited == WAIT_TIMEOUT;
        drop(kill); // 終わっていても、残ったプログラムを止める
        let mut code = 0u32;
        unsafe {
            let _ = GetExitCodeProcess(process.0, &mut code);
        }
        let buf = reader.await?;
        Ok(RunResult { output: buf.text(), status: code as i32 as i64, timed_out })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[tokio::test]
        async fn runs_inside_the_sandbox() {
            let dir = tempfile::tempdir().unwrap();
            let r = run("Set-Content -Path inside.txt -Value ('wr'+'ote-ok'); Get-Content inside.txt; Write-Output 'こんにちは'", dir.path(), false, 60, 64 * 1024).await.unwrap();
            assert!(r.output.contains("wrote-ok"), "{}", r.output);
            assert!(r.output.contains("こんにちは"), "{}", r.output);
            assert_eq!(r.status, 0, "{}", r.output);
            assert!(dir.path().join("inside.txt").exists());

            // 作業フォルダの外（利用者のフォルダ）には書けない
            let outside = std::env::var("USERPROFILE").unwrap() + "\\lisorizon-sandbox-test.txt";
            let r = run(&format!("Set-Content -Path '{outside}' -Value bad"), dir.path(), false, 60, 64 * 1024).await.unwrap();
            assert!(!Path::new(&outside).exists(), "{}", r.output);

            // ネットは使えない
            let r = run("try { (New-Object Net.WebClient).DownloadString('http://example.com') | Out-Null; 'NET-OK' } catch { 'NET-BLOCKED' }", dir.path(), false, 60, 64 * 1024).await.unwrap();
            assert!(r.output.contains("NET-BLOCKED"), "{}", r.output);

            // 利用者のほかのファイルは読めない
            let secret = tempfile::tempdir().unwrap();
            std::fs::write(secret.path().join("s.txt"), "top-secret").unwrap();
            let r = run(&format!("Get-Content -LiteralPath '{}'", secret.path().join("s.txt").display()), dir.path(), false, 60, 64 * 1024).await.unwrap();
            assert!(!r.output.contains("top-secret"), "{}", r.output);

            // 時間を過ぎたら止める
            let r = run("Start-Sleep -Seconds 30", dir.path(), false, 2, 1024).await.unwrap();
            assert!(r.timed_out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffer_keeps_head_and_tail() {
        let mut b = Buffer::new(10);
        b.append(b"0123456789");
        b.append(b"abcdefghijXYZ");
        let t = b.text();
        assert!(t.starts_with("01234") && t.contains("omitted"), "{t}");
    }
}
