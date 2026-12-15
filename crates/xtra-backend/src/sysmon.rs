use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::time::Instant;

#[derive(Debug, Clone, Serialize)]
pub struct SystemStaticInfo {
    pub app_version: String,
    pub is_portable: bool,
    pub data_dir: String,
    pub arch: String,
    pub os_name: String,
    pub cpu_name: String,
    pub cpu_physical_cores: u32,
    pub cpu_logical_cores: u32,
    pub total_ram_mb: u64,
    pub gpu_name: String,
    pub gpu_vram_mb: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct AppTelemetrySample {
    pub cpu_pct: f64,
    pub ram_mb: f64,
    pub ram_rust_mb: f64,
    pub ram_webview_mb: f64,
    pub ram_working_set_mb: f64,
    pub ram_pct: f64,
    pub gpu_pct: f64,
    pub gpu_video_pct: f64,
    pub gpu_3d_pct: f64,
    pub process_count: usize,
    pub uptime_secs: u64,
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::ffi::{c_void, OsString};
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::ptr::null_mut;
    use std::sync::OnceLock;
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, FILETIME, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_BINARY,
        REG_DWORD, REG_QWORD, REG_SZ,
    };
    use windows_sys::Win32::System::SystemInformation::{
        GetLogicalProcessorInformationEx, GlobalMemoryStatusEx, RelationProcessorCore, MEMORYSTATUSEX,
        SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
    };
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    fn to_wide(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn from_wide_ptr(ptr: *const u16) -> String {
        if ptr.is_null() {
            return String::new();
        }
        unsafe {
            let mut len = 0usize;
            while *ptr.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(ptr, len);
            OsString::from_wide(slice).to_string_lossy().into_owned()
        }
    }

    fn reg_read_string(hkey: HKEY, subkey: &str, value_name: &str) -> Option<String> {
        let sub_w = to_wide(subkey);
        let val_w = to_wide(value_name);
        let mut key: HKEY = null_mut();
        unsafe {
            if RegOpenKeyExW(hkey, sub_w.as_ptr(), 0, KEY_READ, &mut key) != ERROR_SUCCESS {
                return None;
            }
            let mut reg_type: u32 = 0;
            let mut cb_data: u32 = 0;
            let st = RegQueryValueExW(
                key,
                val_w.as_ptr(),
                null_mut(),
                &mut reg_type,
                null_mut(),
                &mut cb_data,
            );
            if st != ERROR_SUCCESS || cb_data == 0 || reg_type != REG_SZ {
                RegCloseKey(key);
                return None;
            }
            let mut buf: Vec<u16> = vec![0u16; (cb_data as usize + 1) / 2];
            let st2 = RegQueryValueExW(
                key,
                val_w.as_ptr(),
                null_mut(),
                &mut reg_type,
                buf.as_mut_ptr() as *mut u8,
                &mut cb_data,
            );
            RegCloseKey(key);
            if st2 != ERROR_SUCCESS {
                return None;
            }
            while buf.last() == Some(&0) {
                buf.pop();
            }
            Some(OsString::from_wide(&buf).to_string_lossy().trim().to_string())
        }
    }

    fn reg_read_u64(hkey: HKEY, subkey: &str, value_name: &str) -> Option<u64> {
        let sub_w = to_wide(subkey);
        let val_w = to_wide(value_name);
        let mut key: HKEY = null_mut();
        unsafe {
            if RegOpenKeyExW(hkey, sub_w.as_ptr(), 0, KEY_READ, &mut key) != ERROR_SUCCESS {
                return None;
            }
            let mut reg_type: u32 = 0;
            let mut buf = [0u8; 8];
            let mut cb_data: u32 = buf.len() as u32;
            let st = RegQueryValueExW(
                key,
                val_w.as_ptr(),
                null_mut(),
                &mut reg_type,
                buf.as_mut_ptr(),
                &mut cb_data,
            );
            RegCloseKey(key);
            if st != ERROR_SUCCESS {
                return None;
            }
            if reg_type == REG_QWORD && cb_data >= 8 {
                Some(u64::from_le_bytes(buf))
            } else if (reg_type == REG_DWORD || reg_type == REG_BINARY) && cb_data >= 4 {
                if cb_data >= 8 && reg_type == REG_BINARY {
                    Some(u64::from_le_bytes(buf))
                } else {
                    Some(u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as u64)
                }
            } else {
                None
            }
        }
    }

    fn read_os_name() -> String {
        let key = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
        let raw_prod = reg_read_string(HKEY_LOCAL_MACHINE, key, "ProductName")
            .unwrap_or_else(|| "Windows".to_string());
        let display_ver = reg_read_string(HKEY_LOCAL_MACHINE, key, "DisplayVersion")
            .or_else(|| reg_read_string(HKEY_LOCAL_MACHINE, key, "ReleaseId"))
            .unwrap_or_default();
        let build_str = reg_read_string(HKEY_LOCAL_MACHINE, key, "CurrentBuildNumber")
            .unwrap_or_default();
        let build_num: u32 = build_str.parse().unwrap_or(0);
        let ubr = reg_read_u64(HKEY_LOCAL_MACHINE, key, "UBR").unwrap_or(0);

        // Windows 11 still writes "Windows 10 ..." in ProductName in registry; detect properly via build >= 22000
        let prod = if build_num >= 22000 && raw_prod.contains("Windows 10") {
            raw_prod.replace("Windows 10", "Windows 11")
        } else {
            raw_prod
        };
        let mut out = prod;
        if !display_ver.is_empty() {
            out.push(' ');
            out.push_str(&display_ver);
        }
        if build_num > 0 {
            if ubr > 0 {
                out.push_str(&format!(" (Build {build_num}.{ubr})"));
            } else {
                out.push_str(&format!(" (Build {build_num})"));
            }
        }
        out
    }

    fn read_cpu_name() -> String {
        let raw = reg_read_string(
            HKEY_LOCAL_MACHINE,
            r"HARDWARE\DESCRIPTION\System\CentralProcessor\0",
            "ProcessorNameString",
        )
        .unwrap_or_else(|| "Processeur inconnu".to_string());
        raw.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    fn read_physical_core_count(logical: u32) -> u32 {
        unsafe {
            let mut len: u32 = 0;
            GetLogicalProcessorInformationEx(RelationProcessorCore, null_mut(), &mut len);
            if len == 0 {
                return logical;
            }
            let mut buf = vec![0u8; len as usize];
            let ok = GetLogicalProcessorInformationEx(
                RelationProcessorCore,
                buf.as_mut_ptr() as *mut SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
                &mut len,
            );
            if ok == 0 {
                return logical;
            }
            let mut count = 0u32;
            let mut offset = 0usize;
            while offset + 8 <= len as usize {
                let info = &*(buf.as_ptr().add(offset) as *const SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX);
                if info.Size == 0 || offset + (info.Size as usize) > len as usize {
                    break;
                }
                count += 1;
                offset += info.Size as usize;
            }
            if count > 0 { count } else { logical }
        }
    }

    fn read_total_ram_mb() -> u64 {
        unsafe {
            let mut mem: MEMORYSTATUSEX = std::mem::zeroed();
            mem.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
            if GlobalMemoryStatusEx(&mut mem) != 0 {
                mem.ullTotalPhys / (1024 * 1024)
            } else {
                0
            }
        }
    }

    fn read_primary_gpu() -> (String, u64) {
        let base = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";
        let mut best: Option<(String, u64, bool)> = None;
        for idx in 0..10 {
            let sub = format!("{base}\\{idx:04}");
            let Some(name) = reg_read_string(HKEY_LOCAL_MACHINE, &sub, "DriverDesc") else {
                continue;
            };
            let low = name.to_lowercase();
            if low.contains("basic display") || low.contains("basic render") || low.contains("parsec") || low.contains("virtual") {
                continue;
            }
            let vram_bytes = reg_read_u64(HKEY_LOCAL_MACHINE, &sub, "HardwareInformation.qwMemorySize")
                .or_else(|| reg_read_u64(HKEY_LOCAL_MACHINE, &sub, "HardwareInformation.MemorySize"))
                .unwrap_or(0);
            let vram_mb = vram_bytes / (1024 * 1024);
            let is_discrete = low.contains("nvidia")
                || low.contains("geforce")
                || low.contains("rtx")
                || low.contains("gtx")
                || low.contains("radeon rx")
                || low.contains("arc ");
            let replace = match &best {
                None => true,
                Some((_, best_vram, best_disc)) => {
                    (is_discrete && !*best_disc) || (is_discrete == *best_disc && vram_mb > *best_vram)
                }
            };
            if replace {
                best = Some((name, vram_mb, is_discrete));
            }
        }
        match best {
            Some((n, v, _)) => (n, v),
            None => ("GPU Windows".to_string(), 0),
        }
    }

    fn filetime_to_u64(ft: FILETIME) -> u64 {
        ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
    }

    fn query_process_creation_time(pid: u32) -> Option<u64> {
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return None;
            }
            let mut creation: FILETIME = std::mem::zeroed();
            let mut exit: FILETIME = std::mem::zeroed();
            let mut kernel: FILETIME = std::mem::zeroed();
            let mut user: FILETIME = std::mem::zeroed();
            let ok = GetProcessTimes(h, &mut creation, &mut exit, &mut kernel, &mut user);
            CloseHandle(h);
            if ok != 0 {
                Some(filetime_to_u64(creation))
            } else {
                None
            }
        }
    }

    /// Walks ONLY our exact XtraPlus Desktop process tree (`root_pid` + its own child Electron/WebView/Rust processes),
    /// filtering by executable name AND `CreationTime >= root.CreationTime` to prevent Windows PID-reuse or spawned explorer/browser pollution!
    fn collect_app_process_tree(root_pid: u32, rust_pid: u32) -> Vec<u32> {
        let root_created = query_process_creation_time(root_pid).unwrap_or(0);
        let mut children_by_parent: HashMap<u32, Vec<u32>> = HashMap::new();
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap == INVALID_HANDLE_VALUE {
                return if root_pid == rust_pid { vec![root_pid] } else { vec![root_pid, rust_pid] };
            }
            let mut pe: PROCESSENTRY32W = std::mem::zeroed();
            pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            if Process32FirstW(snap, &mut pe) != 0 {
                loop {
                    let pid = pe.th32ProcessID;
                    if pid != root_pid {
                        let exe = from_wide_ptr(pe.szExeFile.as_ptr()).to_lowercase();
                        if exe == "msedgewebview2.exe"
                            || exe == "electron.exe"
                            || exe == "xtra-backend.exe"
                            || exe.contains("xtraplus")
                        {
                            children_by_parent
                                .entry(pe.th32ParentProcessID)
                                .or_default()
                                .push(pid);
                        }
                    }
                    if Process32NextW(snap, &mut pe) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snap);
        }

        let mut visited: HashSet<u32> = HashSet::new();
        let mut stack = vec![root_pid];
        let mut result = Vec::new();
        while let Some(pid) = stack.pop() {
            if !visited.insert(pid) {
                continue;
            }
            if pid != root_pid && root_created > 0 {
                if let Some(child_created) = query_process_creation_time(pid) {
                    if child_created < root_created {
                        continue;
                    }
                }
            }
            result.push(pid);
            if let Some(kids) = children_by_parent.get(&pid) {
                for &k in kids {
                    if !visited.contains(&k) {
                        stack.push(k);
                    }
                }
            }
        }
        if !visited.contains(&rust_pid) {
            result.push(rust_pid);
        }
        result
    }

    #[repr(C)]
    struct ProcessMemoryCountersEx2 {
        base: PROCESS_MEMORY_COUNTERS_EX,
        private_working_set_size: usize,
        shared_commit_usage: u64,
    }

    #[repr(C)]
    struct VmCountersEx2 {
        peak_virtual_size: usize,
        virtual_size: usize,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
        private_usage: usize,
        private_working_set_size: usize,
        shared_commit_usage: u64,
    }

    #[link(name = "ntdll")]
    extern "system" {
        fn NtQueryInformationProcess(
            process_handle: *mut std::ffi::c_void,
            process_information_class: u32,
            process_information: *mut std::ffi::c_void,
            process_information_length: u32,
            return_length: *mut u32,
        ) -> i32;
    }

    // ==================== NATIVE WDDM D3DKMT GPU TELEMETRY ====================
    // Queries ONLY our app's own PIDs directly via `gdi32.dll!D3DKMTQueryStatistics`
    // (the exact kernel API used by Windows Task Manager), replacing the expensive
    // wildcard `\GPU Engine(*)\Utilization Percentage` PDH query that forced Windows
    // to scan every process on the PC (~6-9% CPU) on every About-page refresh.

    const KMTQAITYPE_NODEMETADATA: u32 = 25;
    const D3DKMT_QUERYSTATISTICS_ADAPTER: u32 = 0;
    const D3DKMT_QUERYSTATISTICS_PROCESS_ADAPTER: u32 = 2;
    const D3DKMT_QUERYSTATISTICS_PROCESS_NODE: u32 = 6;

    const DXGK_ENGINE_TYPE_3D: u32 = 1;
    const DXGK_ENGINE_TYPE_VIDEO_DECODE: u32 = 2;
    const DXGK_ENGINE_TYPE_VIDEO_ENCODE: u32 = 3;
    const DXGK_ENGINE_TYPE_VIDEO_PROCESSING: u32 = 4;
    const DXGK_ENGINE_TYPE_VIDEO_CODEC: u32 = 9;

    const STATUS_DEVICE_REMOVED_1: i32 = 0xC01E_0589u32 as i32;
    const STATUS_DEVICE_REMOVED_2: i32 = 0xC000_02B6u32 as i32;

    #[repr(C)]
    #[derive(Debug, Clone, Copy, Default)]
    struct D3dkmtLuid {
        low_part: u32,
        high_part: i32,
    }

    impl D3dkmtLuid {
        fn to_key(self) -> u64 {
            ((self.high_part as u32 as u64) << 32) | (self.low_part as u64)
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct D3dkmtAdapterInfo {
        h_adapter: u32,
        adapter_luid: D3dkmtLuid,
        num_of_sources: u32,
        precise_present_regions_preferred: i32,
    }

    #[repr(C)]
    struct D3dkmtEnumAdapters2 {
        num_adapters: u32,
        p_adapters: *mut D3dkmtAdapterInfo,
    }

    #[repr(C)]
    struct D3dkmtCloseAdapter {
        h_adapter: u32,
    }

    #[repr(C)]
    struct D3dkmtQueryAdapterInfo {
        h_adapter: u32,
        query_type: u32,
        p_private_driver_data: *mut c_void,
        private_driver_data_size: u32,
    }

    // Inside `#pragma pack(push, 1)` in Windows SDK `d3dkmdt.h` (lines 1493..2501):
    // `sizeof(DXGK_NODEMETADATA) == 74`, `sizeof(D3DKMT_NODEMETADATA) == 78`.
    #[repr(C, packed)]
    struct DxgkNodeMetadata {
        engine_type: u32,
        friendly_name: [u16; 32],
        flags: u32,
        gpu_mmu_supported: u8,
        io_mmu_supported: u8,
    }

    #[repr(C, packed)]
    struct D3dkmtNodeMetadata {
        node_ordinal_and_adapter_index: u32,
        node_data: DxgkNodeMetadata,
    }

    /// Exact x64 ABI layout matching `D3DKMT_QUERYSTATISTICS` (`sizeof == 0x328` = 808 bytes).
    /// - `Type == 0 (ADAPTER)`: `query_result[0] >> 32` is `AdapterInformation.NodeCount`.
    /// - `Type == 6 (PROCESS_NODE)`: `query_result[0] as i64` is `ProcessNodeInformation.RunningTime` (100ns ticks).
    #[repr(C)]
    struct D3dkmtQueryStatistics {
        query_type: u32,
        adapter_luid: D3dkmtLuid,
        h_process: *mut c_void,
        query_result: [u64; 97],
        node_id: u32,
    }

    type FnD3dkmtEnumAdapters2 = unsafe extern "system" fn(*mut D3dkmtEnumAdapters2) -> i32;
    type FnD3dkmtCloseAdapter = unsafe extern "system" fn(*const D3dkmtCloseAdapter) -> i32;
    type FnD3dkmtQueryAdapterInfo = unsafe extern "system" fn(*mut D3dkmtQueryAdapterInfo) -> i32;
    type FnD3dkmtQueryStatistics = unsafe extern "system" fn(*mut D3dkmtQueryStatistics) -> i32;

    #[derive(Clone, Copy)]
    struct D3dkmtApi {
        enum_adapters2: FnD3dkmtEnumAdapters2,
        close_adapter: FnD3dkmtCloseAdapter,
        query_adapter_info: FnD3dkmtQueryAdapterInfo,
        query_statistics: FnD3dkmtQueryStatistics,
    }

    impl D3dkmtApi {
        fn get() -> Option<&'static Self> {
            static API: OnceLock<Option<D3dkmtApi>> = OnceLock::new();
            API.get_or_init(|| unsafe {
                let dll = to_wide("gdi32.dll");
                let hmod = LoadLibraryW(dll.as_ptr());
                if hmod.is_null() {
                    return None;
                }
                let p_enum = GetProcAddress(hmod, b"D3DKMTEnumAdapters2\0".as_ptr())?;
                let p_close = GetProcAddress(hmod, b"D3DKMTCloseAdapter\0".as_ptr())?;
                let p_info = GetProcAddress(hmod, b"D3DKMTQueryAdapterInfo\0".as_ptr())?;
                let p_stats = GetProcAddress(hmod, b"D3DKMTQueryStatistics\0".as_ptr())?;
                Some(D3dkmtApi {
                    enum_adapters2: std::mem::transmute(p_enum),
                    close_adapter: std::mem::transmute(p_close),
                    query_adapter_info: std::mem::transmute(p_info),
                    query_statistics: std::mem::transmute(p_stats),
                })
            })
            .as_ref()
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum GpuNodeKind {
        Render3D,
        Video,
        Other,
    }

    #[derive(Debug, Clone)]
    struct GpuNodeInfo {
        node_id: u32,
        kind: GpuNodeKind,
    }

    #[derive(Debug, Clone)]
    struct GpuAdapterNodes {
        luid: D3dkmtLuid,
        luid_key: u64,
        nodes: Vec<GpuNodeInfo>,
    }

    fn classify_gpu_node(engine_type: u32, friendly_name: &[u16; 32]) -> GpuNodeKind {
        match engine_type {
            DXGK_ENGINE_TYPE_3D => GpuNodeKind::Render3D,
            DXGK_ENGINE_TYPE_VIDEO_DECODE
            | DXGK_ENGINE_TYPE_VIDEO_ENCODE
            | DXGK_ENGINE_TYPE_VIDEO_PROCESSING
            | DXGK_ENGINE_TYPE_VIDEO_CODEC => GpuNodeKind::Video,
            _ => {
                let len = friendly_name
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(friendly_name.len());
                if len > 0 {
                    let low = OsString::from_wide(&friendly_name[..len])
                        .to_string_lossy()
                        .to_lowercase();
                    if low.contains("video")
                        || low.contains("nvdec")
                        || low.contains("vcn")
                        || low.contains("qsv")
                    {
                        return GpuNodeKind::Video;
                    }
                    if low == "3d" {
                        return GpuNodeKind::Render3D;
                    }
                }
                GpuNodeKind::Other
            }
        }
    }

    fn discover_gpu_adapters() -> Vec<GpuAdapterNodes> {
        let Some(api) = D3dkmtApi::get() else {
            return Vec::new();
        };
        unsafe {
            let mut enum_req = D3dkmtEnumAdapters2 {
                num_adapters: 0,
                p_adapters: null_mut(),
            };
            if (api.enum_adapters2)(&mut enum_req) != 0 || enum_req.num_adapters == 0 {
                return Vec::new();
            }
            let cap = (enum_req.num_adapters as usize).min(64);
            let mut raw_adapters = vec![D3dkmtAdapterInfo::default(); cap];
            enum_req.num_adapters = cap as u32;
            enum_req.p_adapters = raw_adapters.as_mut_ptr();
            if (api.enum_adapters2)(&mut enum_req) != 0 {
                return Vec::new();
            }
            let count = (enum_req.num_adapters as usize).min(raw_adapters.len());
            let mut seen_luids: HashSet<u64> = HashSet::with_capacity(count);
            let mut result = Vec::with_capacity(count);

            for info in &raw_adapters[..count] {
                let luid_key = info.adapter_luid.to_key();
                if seen_luids.insert(luid_key) {
                    let mut qs: D3dkmtQueryStatistics = std::mem::zeroed();
                    qs.query_type = D3DKMT_QUERYSTATISTICS_ADAPTER;
                    qs.adapter_luid = info.adapter_luid;
                    if (api.query_statistics)(&mut qs) == 0 {
                        let node_count = ((qs.query_result[0] >> 32) as u32).min(256);
                        if node_count > 0 {
                            let mut nodes = Vec::with_capacity(node_count as usize);
                            for node_id in 0..node_count {
                                let mut meta: D3dkmtNodeMetadata = std::mem::zeroed();
                                meta.node_ordinal_and_adapter_index = node_id;
                                let mut qai = D3dkmtQueryAdapterInfo {
                                    h_adapter: info.h_adapter,
                                    query_type: KMTQAITYPE_NODEMETADATA,
                                    p_private_driver_data: &mut meta as *mut D3dkmtNodeMetadata
                                        as *mut c_void,
                                    private_driver_data_size: std::mem::size_of::<D3dkmtNodeMetadata>()
                                        as u32,
                                };
                                let kind = if (api.query_adapter_info)(&mut qai) == 0 {
                                    let eng_type = meta.node_data.engine_type;
                                    let friendly = meta.node_data.friendly_name;
                                    classify_gpu_node(eng_type, &friendly)
                                } else {
                                    GpuNodeKind::Other
                                };
                                nodes.push(GpuNodeInfo { node_id, kind });
                            }
                            result.push(GpuAdapterNodes {
                                luid: info.adapter_luid,
                                luid_key,
                                nodes,
                            });
                        }
                    }
                }
                // Always release the kernel adapter handle immediately after reading static metadata.
                let close = D3dkmtCloseAdapter {
                    h_adapter: info.h_adapter,
                };
                let _ = (api.close_adapter)(&close);
            }
            result
        }
    }

    /// Reads CPU time, memory (`PrivateWorkingSetSize` + `WorkingSetSize`), and per-engine
    /// D3DKMT GPU running times for a single PID using ONE `OpenProcess` handle.
    fn query_process_metrics_and_gpu(
        pid: u32,
        adapters: &[GpuAdapterNodes],
        api: Option<&D3dkmtApi>,
        out_gpu_times: &mut Vec<(usize, u32, u64)>,
        out_device_removed: &mut bool,
    ) -> Option<(u64, u64, u64)> {
        unsafe {
            // `D3DKMTQueryStatistics` requires `PROCESS_QUERY_INFORMATION` on Windows 10/11
            // (all our own app PIDs share our user token so this always succeeds; fall back
            // to `PROCESS_QUERY_LIMITED_INFORMATION` for CPU/RAM if ever denied).
            let mut h = OpenProcess(PROCESS_QUERY_INFORMATION, 0, pid);
            let can_query_gpu = !h.is_null();
            if h.is_null() {
                h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                if h.is_null() {
                    return None;
                }
            }
            let mut creation: FILETIME = std::mem::zeroed();
            let mut exit: FILETIME = std::mem::zeroed();
            let mut kernel: FILETIME = std::mem::zeroed();
            let mut user: FILETIME = std::mem::zeroed();
            let cpu_100ns = if GetProcessTimes(h, &mut creation, &mut exit, &mut kernel, &mut user) != 0 {
                filetime_to_u64(kernel).saturating_add(filetime_to_u64(user))
            } else {
                0
            };

            // 1) Fast native Win10 22H2+ / Win11 `PROCESS_MEMORY_COUNTERS_EX2.PrivateWorkingSetSize`
            let mut pmc2: ProcessMemoryCountersEx2 = std::mem::zeroed();
            pmc2.base.cb = std::mem::size_of::<ProcessMemoryCountersEx2>() as u32;
            let (priv_ws_b, ws_b) = if K32GetProcessMemoryInfo(
                h,
                &mut pmc2 as *mut ProcessMemoryCountersEx2 as *mut _,
                pmc2.base.cb,
            ) != 0
                && pmc2.private_working_set_size > 0
            {
                (
                    pmc2.private_working_set_size as u64,
                    pmc2.base.WorkingSetSize as u64,
                )
            } else {
                // 2) Universal Win8.1 / Win10 / Win11 fallback via `NtQueryInformationProcess(ProcessVmCounters)`
                let mut vm2: VmCountersEx2 = std::mem::zeroed();
                let mut ret_len: u32 = 0;
                let st = NtQueryInformationProcess(
                    h,
                    3, // ProcessVmCounters
                    &mut vm2 as *mut VmCountersEx2 as *mut _,
                    std::mem::size_of::<VmCountersEx2>() as u32,
                    &mut ret_len,
                );
                if st >= 0 && vm2.private_working_set_size > 0 {
                    (vm2.private_working_set_size as u64, vm2.working_set_size as u64)
                } else {
                    let mut pmc: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
                    pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
                    if K32GetProcessMemoryInfo(
                        h,
                        &mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX as *mut _,
                        pmc.cb,
                    ) != 0
                    {
                        (pmc.WorkingSetSize as u64, pmc.WorkingSetSize as u64)
                    } else {
                        (0, 0)
                    }
                }
            };

            // 3) Targeted per-PID GPU engine running time via D3DKMTQueryStatistics
            if can_query_gpu {
                if let Some(d3d) = api {
                    let mut qs: D3dkmtQueryStatistics = std::mem::zeroed();
                    for (a_idx, adapter) in adapters.iter().enumerate() {
                        // Quick 1-syscall check: if this PID has no graphics device on this
                        // adapter, `PROCESS_ADAPTER` returns non-zero immediately (skipping all nodes).
                        qs.query_type = D3DKMT_QUERYSTATISTICS_PROCESS_ADAPTER;
                        qs.adapter_luid = adapter.luid;
                        qs.h_process = h as *mut c_void;
                        qs.node_id = 0;
                        let st_proc = (d3d.query_statistics)(&mut qs);
                        if st_proc != 0 {
                            if st_proc == STATUS_DEVICE_REMOVED_1 || st_proc == STATUS_DEVICE_REMOVED_2 {
                                *out_device_removed = true;
                            }
                            continue;
                        }
                        for node in &adapter.nodes {
                            qs.query_type = D3DKMT_QUERYSTATISTICS_PROCESS_NODE;
                            qs.adapter_luid = adapter.luid;
                            qs.h_process = h as *mut c_void;
                            qs.query_result[0] = 0;
                            qs.node_id = node.node_id;
                            if (d3d.query_statistics)(&mut qs) == 0 {
                                let rt = qs.query_result[0] as i64;
                                if rt > 0 {
                                    out_gpu_times.push((a_idx, node.node_id, rt as u64));
                                }
                            }
                        }
                    }
                }
            }

            CloseHandle(h);
            Some((cpu_100ns, priv_ws_b, ws_b))
        }
    }

    pub struct SysMonitor {
        started_at: Instant,
        root_pid: u32,
        rust_pid: u32,
        logical_cores: u32,
        total_ram_mb: u64,
        last_sample_at: Option<Instant>,
        last_cpu_by_pid: HashMap<u32, u64>,
        cached_pids: Vec<u32>,
        cached_pids_at: Option<Instant>,
        gpu_adapters: Vec<GpuAdapterNodes>,
        gpu_adapters_scanned_at: Option<Instant>,
        last_gpu_node_time: HashMap<(u32, u64, u32), u64>,
    }

    impl SysMonitor {
        pub fn new(parent_pid: Option<u32>) -> Self {
            let logical = std::thread::available_parallelism()
                .map(|n| n.get() as u32)
                .unwrap_or(4);
            let self_pid = std::process::id();
            Self {
                started_at: Instant::now(),
                root_pid: parent_pid.unwrap_or(self_pid),
                rust_pid: self_pid,
                logical_cores: logical.max(1),
                total_ram_mb: read_total_ram_mb(),
                last_sample_at: None,
                last_cpu_by_pid: HashMap::new(),
                cached_pids: Vec::new(),
                cached_pids_at: None,
                gpu_adapters: Vec::new(),
                gpu_adapters_scanned_at: None,
                last_gpu_node_time: HashMap::new(),
            }
        }

        pub fn static_info(&self, is_portable: bool, data_dir: String) -> SystemStaticInfo {
            let (gpu_name, gpu_vram_mb) = read_primary_gpu();
            SystemStaticInfo {
                app_version: env!("CARGO_PKG_VERSION").to_string(),
                is_portable,
                data_dir,
                arch: std::env::consts::ARCH.to_string(),
                os_name: read_os_name(),
                cpu_name: read_cpu_name(),
                cpu_physical_cores: read_physical_core_count(self.logical_cores),
                cpu_logical_cores: self.logical_cores,
                total_ram_mb: self.total_ram_mb,
                gpu_name,
                gpu_vram_mb,
            }
        }

        fn ensure_gpu_adapters(&mut self, now: Instant) {
            let should_scan = match self.gpu_adapters_scanned_at {
                None => true,
                Some(t) => self.gpu_adapters.is_empty() && now.duration_since(t).as_secs() >= 30,
            };
            if should_scan {
                self.gpu_adapters = discover_gpu_adapters();
                self.gpu_adapters_scanned_at = Some(now);
            }
        }

        fn refresh_pids_if_needed(&mut self, now: Instant) {
            let stale = match self.cached_pids_at {
                None => true,
                Some(t) => now.duration_since(t).as_secs() >= 6 || self.cached_pids.is_empty(),
            };
            if stale {
                self.cached_pids = collect_app_process_tree(self.root_pid, self.rust_pid);
                self.cached_pids_at = Some(now);
            }
        }

        pub fn sample(&mut self) -> AppTelemetrySample {
            let now = Instant::now();
            self.ensure_gpu_adapters(now);
            self.refresh_pids_if_needed(now);
            let pids_vec = self.cached_pids.clone();
            let d3d_api = D3dkmtApi::get();

            let mut total_mem_bytes = 0u64;
            let mut rust_mem_bytes = 0u64;
            let mut webview_mem_bytes = 0u64;
            let mut total_ws_bytes = 0u64;
            let mut cpu_delta_100ns = 0u64;
            let mut alive_count = 0usize;
            let mut next_cpu_map: HashMap<u32, u64> = HashMap::with_capacity(pids_vec.len());
            let mut next_gpu_node_time: HashMap<(u32, u64, u32), u64> = HashMap::new();
            let mut gpu_delta_by_node: HashMap<(usize, u32), u64> = HashMap::new();
            let mut pid_gpu_scratch: Vec<(usize, u32, u64)> = Vec::with_capacity(16);
            let mut device_removed = false;

            for &pid in &pids_vec {
                pid_gpu_scratch.clear();
                if let Some((cpu_100ns, priv_ws_b, ws_b)) = query_process_metrics_and_gpu(
                    pid,
                    &self.gpu_adapters,
                    d3d_api,
                    &mut pid_gpu_scratch,
                    &mut device_removed,
                ) {
                    alive_count += 1;
                    total_mem_bytes = total_mem_bytes.saturating_add(priv_ws_b);
                    total_ws_bytes = total_ws_bytes.saturating_add(ws_b);
                    if pid == self.rust_pid {
                        rust_mem_bytes = rust_mem_bytes.saturating_add(priv_ws_b);
                    } else {
                        webview_mem_bytes = webview_mem_bytes.saturating_add(priv_ws_b);
                    }
                    if let Some(&prev) = self.last_cpu_by_pid.get(&pid) {
                        if cpu_100ns >= prev {
                            cpu_delta_100ns = cpu_delta_100ns.saturating_add(cpu_100ns - prev);
                        }
                    }
                    next_cpu_map.insert(pid, cpu_100ns);

                    for &(a_idx, node_id, rt_100ns) in &pid_gpu_scratch {
                        let luid_key = self.gpu_adapters[a_idx].luid_key;
                        let key = (pid, luid_key, node_id);
                        if let Some(&prev_rt) = self.last_gpu_node_time.get(&key) {
                            if rt_100ns >= prev_rt {
                                let d = rt_100ns - prev_rt;
                                if d > 0 {
                                    *gpu_delta_by_node.entry((a_idx, node_id)).or_insert(0) += d;
                                }
                            }
                        }
                        next_gpu_node_time.insert(key, rt_100ns);
                    }
                }
            }

            if alive_count < pids_vec.len() {
                self.cached_pids_at = None;
            }
            if device_removed {
                self.gpu_adapters.clear();
                self.gpu_adapters_scanned_at = None;
            }

            let elapsed_100ns = self
                .last_sample_at
                .map(|prev_at| now.duration_since(prev_at).as_nanos() as f64 / 100.0)
                .unwrap_or(0.0);

            let (cpu_pct, gpu_pct, gpu_video_pct, gpu_3d_pct) = if elapsed_100ns > 100_000.0 {
                let cpu = ((cpu_delta_100ns as f64)
                    / (elapsed_100ns * self.logical_cores as f64)
                    * 100.0)
                    .clamp(0.0, 100.0);

                let mut total_gpu = 0.0f64;
                let mut pct_video = 0.0f64;
                let mut pct_3d = 0.0f64;
                for ((a_idx, node_id), delta_100ns) in gpu_delta_by_node {
                    let pct = ((delta_100ns as f64) / elapsed_100ns * 100.0).clamp(0.0, 100.0);
                    if pct > total_gpu {
                        total_gpu = pct;
                    }
                    if let Some(adapter) = self.gpu_adapters.get(a_idx) {
                        if let Some(node) = adapter.nodes.iter().find(|n| n.node_id == node_id) {
                            match node.kind {
                                GpuNodeKind::Video => {
                                    if pct > pct_video {
                                        pct_video = pct;
                                    }
                                }
                                GpuNodeKind::Render3D => {
                                    if pct > pct_3d {
                                        pct_3d = pct;
                                    }
                                }
                                GpuNodeKind::Other => {}
                            }
                        }
                    }
                }
                (cpu, total_gpu, pct_video, pct_3d)
            } else {
                (0.0, 0.0, 0.0, 0.0)
            };

            self.last_sample_at = Some(now);
            self.last_cpu_by_pid = next_cpu_map;
            self.last_gpu_node_time = next_gpu_node_time;

            let to_mb = |b: u64| (b as f64) / (1024.0 * 1024.0);
            let ram_mb = to_mb(total_mem_bytes);
            let ram_pct = if self.total_ram_mb > 0 {
                (ram_mb / (self.total_ram_mb as f64) * 100.0).clamp(0.0, 100.0)
            } else {
                0.0
            };

            AppTelemetrySample {
                cpu_pct: (cpu_pct * 10.0).round() / 10.0,
                ram_mb: (ram_mb * 10.0).round() / 10.0,
                ram_rust_mb: (to_mb(rust_mem_bytes) * 10.0).round() / 10.0,
                ram_webview_mb: (to_mb(webview_mem_bytes) * 10.0).round() / 10.0,
                ram_working_set_mb: (to_mb(total_ws_bytes) * 10.0).round() / 10.0,
                ram_pct: (ram_pct * 10.0).round() / 10.0,
                gpu_pct: (gpu_pct * 10.0).round() / 10.0,
                gpu_video_pct: (gpu_video_pct * 10.0).round() / 10.0,
                gpu_3d_pct: (gpu_3d_pct * 10.0).round() / 10.0,
                process_count: alive_count.max(1),
                uptime_secs: now.duration_since(self.started_at).as_secs(),
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn d3dkmt_struct_abi_matches_windows_sdk() {
            assert_eq!(std::mem::size_of::<D3dkmtLuid>(), 8);
            assert_eq!(std::mem::size_of::<D3dkmtAdapterInfo>(), 20);
            assert_eq!(std::mem::size_of::<D3dkmtCloseAdapter>(), 4);
            assert_eq!(std::mem::size_of::<DxgkNodeMetadata>(), 74);
            assert_eq!(std::mem::size_of::<D3dkmtNodeMetadata>(), 78);
            #[cfg(target_arch = "x86_64")]
            {
                assert_eq!(std::mem::size_of::<D3dkmtEnumAdapters2>(), 16);
                assert_eq!(std::mem::size_of::<D3dkmtQueryAdapterInfo>(), 24);
                assert_eq!(std::mem::size_of::<D3dkmtQueryStatistics>(), 0x328);
                assert_eq!(std::mem::offset_of!(D3dkmtQueryStatistics, h_process), 16);
                assert_eq!(std::mem::offset_of!(D3dkmtQueryStatistics, query_result), 24);
                assert_eq!(std::mem::offset_of!(D3dkmtQueryStatistics, node_id), 0x320);
            }
        }

        #[test]
        fn d3dkmt_discovers_gpu_and_samples_fast() {
            let adapters = discover_gpu_adapters();
            assert!(!adapters.is_empty(), "Expected at least one WDDM GPU adapter");
            let total_nodes: usize = adapters.iter().map(|a| a.nodes.len()).sum();
            assert!(total_nodes > 0, "Expected at least one GPU engine node");
            eprintln!("D3DKMT discovered {} adapter(s), {} total nodes:", adapters.len(), total_nodes);
            for (i, a) in adapters.iter().enumerate() {
                let n_3d = a.nodes.iter().filter(|n| n.kind == GpuNodeKind::Render3D).count();
                let n_vid = a.nodes.iter().filter(|n| n.kind == GpuNodeKind::Video).count();
                eprintln!(
                    "  adapter[{i}] luid=0x{:016x} nodes={} (3D={n_3d}, Video={n_vid})",
                    a.luid_key,
                    a.nodes.len()
                );
            }

            let mut mon = SysMonitor::new(None);
            let _ = mon.sample(); // prime
            std::thread::sleep(std::time::Duration::from_millis(50));

            let t0 = Instant::now();
            let iters = 20u32;
            let mut last = None;
            for _ in 0..iters {
                last = Some(mon.sample());
            }
            let avg_us = t0.elapsed().as_micros() / (iters as u128);
            eprintln!("SysMonitor::sample() average = {} us ({:.3} ms), sample = {:?}", avg_us, avg_us as f64 / 1000.0, last);
            assert!(avg_us < 25_000, "SysMonitor::sample() too slow: {} us", avg_us);

            // Live verification against real GPU-active processes on this machine (e.g. Electron/Firefox/Chromium)
            let api = D3dkmtApi::get().expect("D3DKMT API must be available");
            let mut active_pids = Vec::new();
            unsafe {
                let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
                if snap != INVALID_HANDLE_VALUE {
                    let mut pe: PROCESSENTRY32W = std::mem::zeroed();
                    pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
                    if Process32FirstW(snap, &mut pe) != 0 {
                        loop {
                            let exe = from_wide_ptr(pe.szExeFile.as_ptr()).to_lowercase();
                            if exe.contains("xtraplus") || exe.contains("firefox") || exe.contains("antigravity") || exe.contains("discord") {
                                active_pids.push((pe.th32ProcessID, exe));
                            }
                            if Process32NextW(snap, &mut pe) == 0 {
                                break;
                            }
                        }
                    }
                    CloseHandle(snap);
                }
            }
            let mut gpu_procs = 0usize;
            let mut scratch = Vec::new();
            let mut dev_rem = false;
            let mut t1_map: HashMap<(u32, usize, u32), u64> = HashMap::new();
            let sample_t0 = Instant::now();
            for &(pid, _) in &active_pids {
                scratch.clear();
                let _ = query_process_metrics_and_gpu(pid, &adapters, Some(api), &mut scratch, &mut dev_rem);
                if !scratch.is_empty() {
                    gpu_procs += 1;
                    for &(a_idx, node_id, rt) in &scratch {
                        t1_map.insert((pid, a_idx, node_id), rt);
                    }
                }
            }
            let scan_us = sample_t0.elapsed().as_micros();
            std::thread::sleep(std::time::Duration::from_millis(800));
            let dt_100ns = sample_t0.elapsed().as_nanos() as f64 / 100.0;
            let mut max_pct = 0.0f64;
            for &(pid, ref exe) in &active_pids {
                scratch.clear();
                let _ = query_process_metrics_and_gpu(pid, &adapters, Some(api), &mut scratch, &mut dev_rem);
                for &(a_idx, node_id, rt2) in &scratch {
                    if let Some(&rt1) = t1_map.get(&(pid, a_idx, node_id)) {
                        if rt2 > rt1 {
                            let d = rt2 - rt1;
                            let pct = (d as f64) / dt_100ns * 100.0;
                            if pct > max_pct {
                                max_pct = pct;
                            }
                            let kind = adapters[a_idx].nodes.iter().find(|n| n.node_id == node_id).map(|n| n.kind);
                            eprintln!("  LIVE GPU pid={pid} ({exe}) adapter={a_idx} node={node_id} ({kind:?}) delta={d} ticks -> {pct:.2}% (dt={:.0}ms)", dt_100ns / 10_000.0);
                        }
                    }
                }
            }
            eprintln!("Scanned {} browser/app PIDs ({} with active GPU contexts) in {} us ({:.3} ms); max_pct={:.2}%", active_pids.len(), gpu_procs, scan_us, scan_us as f64 / 1000.0, max_pct);
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    pub struct SysMonitor {
        started_at: Instant,
    }

    impl SysMonitor {
        pub fn new(_parent_pid: Option<u32>) -> Self {
            Self { started_at: Instant::now() }
        }
        pub fn static_info(&self, is_portable: bool, data_dir: String) -> SystemStaticInfo {
            let logical = std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(4);
            SystemStaticInfo {
                app_version: env!("CARGO_PKG_VERSION").to_string(),
                is_portable,
                data_dir,
                arch: std::env::consts::ARCH.to_string(),
                os_name: std::env::consts::OS.to_string(),
                cpu_name: "CPU".to_string(),
                cpu_physical_cores: logical,
                cpu_logical_cores: logical,
                total_ram_mb: 0,
                gpu_name: "GPU".to_string(),
                gpu_vram_mb: 0,
            }
        }
        pub fn sample(&mut self) -> AppTelemetrySample {
            AppTelemetrySample {
                cpu_pct: 0.0,
                ram_mb: 0.0,
                ram_rust_mb: 0.0,
                ram_webview_mb: 0.0,
                ram_working_set_mb: 0.0,
                ram_pct: 0.0,
                gpu_pct: 0.0,
                gpu_video_pct: 0.0,
                gpu_3d_pct: 0.0,
                process_count: 1,
                uptime_secs: self.started_at.elapsed().as_secs(),
            }
        }
    }
}

pub use imp::SysMonitor;
