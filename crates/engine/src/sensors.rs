//! Windows の測定：温度・熱による制限・メモリ・スワップ（ページファイル）・電池。管理者の権限は要らない
//!
//! - 温度：パフォーマンス カウンター「Thermal Zone Information」の High Precision Temperature（0.1 K）
//! - 熱の段階：同じく % Passive Limit（100 未満なら、熱のため CPU が抑えられている）
//! - メモリの段階：Windows のメモリ不足の知らせ（低メモリの通知）と、空きの割合
//! - スワップ：アプリを始めてから増えたページファイルの使用量と、ページの書き出しの量

use lisorizon_core::protection::{MemoryLevel, Reading, ThermalLevel};

#[cfg(windows)]
pub use win::SensorReader;

#[cfg(not(windows))]
pub struct SensorReader;
#[cfg(not(windows))]
impl SensorReader {
    pub fn new() -> Self {
        SensorReader
    }
    pub fn read(&self) -> Reading {
        Reading::default()
    }
    pub fn total_gb(&self) -> f64 {
        16.0
    }
}

/// % Passive Limit（いくつかの熱の区域の一番低いもの）から段階を決める
pub fn thermal_from_passive(limit: Option<f64>) -> ThermalLevel {
    match limit {
        None => ThermalLevel::Nominal,
        Some(l) if l >= 100.0 => ThermalLevel::Nominal,
        Some(l) if l >= 80.0 => ThermalLevel::Fair,
        Some(l) if l >= 50.0 => ThermalLevel::Serious,
        Some(_) => ThermalLevel::Critical,
    }
}

/// ページの書き出しを「スワップしている」と数えるほど、メモリが窮屈か
pub fn memory_is_tight(low_notification: bool, available_fraction: f64) -> bool {
    low_notification || available_fraction < 0.20
}

/// 空きの割合と Windows の知らせから、メモリの段階を決める
pub fn memory_level(low_notification: bool, available_fraction: f64) -> MemoryLevel {
    if available_fraction < 0.04 {
        MemoryLevel::Critical
    } else if low_notification || available_fraction < 0.10 {
        MemoryLevel::Warning
    } else {
        MemoryLevel::Normal
    }
}

#[cfg(windows)]
mod win {
    use super::*;
    use parking_lot::Mutex;
    use std::time::Instant;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::Memory::{CreateMemoryResourceNotification, LowMemoryResourceNotification, QueryMemoryResourceNotification};
    use windows::Win32::System::Performance::*;
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

    const GB: f64 = 1_073_741_824.0;

    /// すべてのページファイルで使っている量（GB）
    fn page_file_in_use() -> Option<f64> {
        use windows::Win32::System::ProcessStatus::{EnumPageFilesW, ENUM_PAGE_FILE_INFORMATION};
        use windows::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};
        unsafe extern "system" fn add(ctx: *mut core::ffi::c_void, info: *mut ENUM_PAGE_FILE_INFORMATION, _name: PCWSTR) -> windows::core::BOOL {
            let total = &mut *(ctx as *mut usize);
            *total += (*info).TotalInUse;
            windows::core::BOOL(1)
        }
        let mut pages: usize = 0;
        unsafe { EnumPageFilesW(Some(add), &mut pages as *mut usize as *mut _) }.ok()?;
        let mut si = SYSTEM_INFO::default();
        unsafe { GetSystemInfo(&mut si) };
        Some(pages as f64 * si.dwPageSize as f64 / GB)
    }

    struct Pdh {
        query: PDH_HQUERY,
        temp: Option<PDH_HCOUNTER>,
        passive: Option<PDH_HCOUNTER>,
        pages_out: Option<PDH_HCOUNTER>,
        page_bytes: f64,
    }
    unsafe impl Send for Pdh {}

    impl Pdh {
        fn open() -> Option<Pdh> {
            unsafe {
                let mut query = PDH_HQUERY::default();
                if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) != 0 {
                    return None;
                }
                let add = |path: PCWSTR| -> Option<PDH_HCOUNTER> {
                    let mut c = PDH_HCOUNTER::default();
                    // 英語の名前で足す（日本語の Windows でも使える）
                    (PdhAddEnglishCounterW(query, path, 0, &mut c) == 0).then_some(c)
                };
                let temp = add(w!("\\Thermal Zone Information(*)\\High Precision Temperature"));
                let passive = add(w!("\\Thermal Zone Information(*)\\% Passive Limit"));
                let pages_out = add(w!("\\Memory\\Pages Output/sec"));
                let _ = PdhCollectQueryData(query);
                let mut si = windows::Win32::System::SystemInformation::SYSTEM_INFO::default();
                windows::Win32::System::SystemInformation::GetSystemInfo(&mut si);
                Some(Pdh { query, temp, passive, pages_out, page_bytes: si.dwPageSize as f64 })
            }
        }

        /// すべての区域の値
        fn values(&self, c: PDH_HCOUNTER) -> Vec<f64> {
            unsafe {
                let mut size = 0u32;
                let mut count = 0u32;
                let _ = PdhGetFormattedCounterArrayW(c, PDH_FMT_DOUBLE, &mut size, &mut count, None);
                if size == 0 {
                    return vec![];
                }
                let mut buf = vec![0u8; size as usize];
                let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
                if PdhGetFormattedCounterArrayW(c, PDH_FMT_DOUBLE, &mut size, &mut count, Some(items)) != 0 {
                    return vec![];
                }
                (0..count as usize)
                    .filter_map(|i| {
                        let it = &*items.add(i);
                        (it.FmtValue.CStatus == 0).then(|| it.FmtValue.Anonymous.doubleValue)
                    })
                    .collect()
            }
        }

        fn value(&self, c: PDH_HCOUNTER) -> Option<f64> {
            unsafe {
                let mut v = PDH_FMT_COUNTERVALUE::default();
                (PdhGetFormattedCounterValue(c, PDH_FMT_DOUBLE, None, &mut v) == 0 && v.CStatus == 0).then(|| v.Anonymous.doubleValue)
            }
        }
    }

    impl Drop for Pdh {
        fn drop(&mut self) {
            unsafe {
                let _ = PdhCloseQuery(self.query);
            }
        }
    }

    struct Inner {
        pdh: Option<Pdh>,
        low: Option<HANDLE>,
        /// アプリを始めたときのページファイルの使用量（GB）
        base_swap: Option<f64>,
        /// 書き出したページの合計（GB）
        swapped_out: f64,
        last: Instant,
    }
    unsafe impl Send for Inner {}

    pub struct SensorReader {
        inner: Mutex<Inner>,
    }

    impl Default for SensorReader {
        fn default() -> Self {
            Self::new()
        }
    }

    impl SensorReader {
        pub fn new() -> Self {
            let low = unsafe { CreateMemoryResourceNotification(LowMemoryResourceNotification).ok() };
            SensorReader { inner: Mutex::new(Inner { pdh: Pdh::open(), low, base_swap: None, swapped_out: 0.0, last: Instant::now() }) }
        }

        fn memory() -> Option<MEMORYSTATUSEX> {
            let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
            unsafe { GlobalMemoryStatusEx(&mut m) }.ok().map(|_| m)
        }

        /// この PC のメモリの大きさ（GB）
        pub fn total_gb(&self) -> f64 {
            Self::memory().map(|m| m.ullTotalPhys as f64 / GB).unwrap_or(16.0)
        }

        pub fn read(&self) -> Reading {
            let mut g = self.inner.lock();
            let mut r = Reading::default();
            let elapsed = g.last.elapsed().as_secs_f64();
            g.last = Instant::now();
            let mut paged_out: Option<f64> = None;
            let mut tight = false;

            if let Some(pdh) = &g.pdh {
                unsafe {
                    let _ = PdhCollectQueryData(pdh.query);
                }
                if let Some(c) = pdh.temp {
                    // 0.1 K。一番熱い区域を使う（0 や変な値は読めないとみなす）
                    let t = pdh.values(c).into_iter().map(|v| v / 10.0 - 273.15).filter(|c| *c > 1.0 && *c < 150.0).fold(f64::NAN, f64::max);
                    if t.is_finite() {
                        r.chip_c = Some(t);
                    }
                }
                let passive = pdh.passive.map(|c| pdh.values(c)).and_then(|v| v.into_iter().filter(|x| *x > 0.0).reduce(f64::min));
                r.thermal = thermal_from_passive(passive);
                if let Some(c) = pdh.pages_out {
                    paged_out = Some(pdh.value(c).map(|rate| (rate * elapsed * pdh.page_bytes / GB).max(0.0)).unwrap_or(0.0));
                }
            }

            if let Some(m) = Self::memory() {
                let total = m.ullTotalPhys as f64;
                let avail = m.ullAvailPhys as f64;
                r.available_gb = Some(avail / GB);
                let low = g
                    .low
                    .map(|h| {
                        let mut state = windows::core::BOOL(0);
                        unsafe { QueryMemoryResourceNotification(h, &mut state) }.is_ok() && state.as_bool()
                    })
                    .unwrap_or(false);
                let fraction = if total > 0.0 { avail / total } else { 1.0 };
                r.memory = memory_level(low, fraction);
                tight = memory_is_tight(low, fraction);
            }
            // ページファイルに実際に書き出している量（GPU などが確約だけしたメモリは数えない）
            if let Some(swap) = page_file_in_use() {
                let base = *g.base_swap.get_or_insert(swap);
                r.swap_gb = Some((swap - base).max(0.0));
            }
            // 空きが十分あるときの書き出しは、Windows がふだんから行う。メモリが窮屈なときだけ数える
            if let Some(out) = paged_out {
                if tight {
                    g.swapped_out += out;
                }
                r.swapped_out_gb = Some(g.swapped_out);
            }

            let mut ps = SYSTEM_POWER_STATUS::default();
            if unsafe { GetSystemPowerStatus(&mut ps) }.is_ok() {
                // 128 は電池なし、255 は不明
                let has_battery = ps.BatteryFlag != 128 && ps.BatteryFlag != 255;
                r.on_battery = has_battery && ps.ACLineStatus == 0;
                if has_battery && ps.BatteryLifePercent <= 100 {
                    r.battery_percent = Some(ps.BatteryLifePercent as i32);
                }
            }
            r
        }
    }

    impl Drop for SensorReader {
        fn drop(&mut self) {
            if let Some(h) = self.inner.lock().low.take() {
                unsafe {
                    let _ = CloseHandle(h);
                }
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn reads_this_pc() {
            let s = SensorReader::new();
            let _ = s.read();
            std::thread::sleep(std::time::Duration::from_millis(300));
            let r = s.read();
            eprintln!("{r:?}");
            assert!(r.available_gb.unwrap() > 0.0);
            assert!(r.swap_gb.is_some(), "page file use should be readable");
            assert!(s.total_gb() > 1.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels() {
        assert_eq!(thermal_from_passive(Some(100.0)), ThermalLevel::Nominal);
        assert_eq!(thermal_from_passive(Some(85.0)), ThermalLevel::Fair);
        assert_eq!(thermal_from_passive(Some(60.0)), ThermalLevel::Serious);
        assert_eq!(thermal_from_passive(Some(20.0)), ThermalLevel::Critical);
        assert_eq!(memory_level(false, 0.5), MemoryLevel::Normal);
        assert_eq!(memory_level(true, 0.5), MemoryLevel::Warning);
        assert_eq!(memory_level(false, 0.02), MemoryLevel::Critical);
        // 空きが多いときのページの書き出しは、スワップと数えない
        assert!(!memory_is_tight(false, 0.6));
        assert!(memory_is_tight(false, 0.15));
        assert!(memory_is_tight(true, 0.6));
    }
}
