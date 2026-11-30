//! Windows 本机辅助：进程检测、磁盘空间、系统信息采集。
//!
//! 仅使用普通用户权限可完成的查询；需要 UAC 的操作不放在本 crate。

use serde::Serialize;
use std::process::Command;

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetLogicalDrives() -> u32;
    fn GetDriveTypeW(root_path: *const u16) -> u32;
    fn GetDiskFreeSpaceExW(
        directory: *const u16,
        available_to_caller: *mut u64,
        total: *mut u64,
        free: *mut u64,
    ) -> i32;
}

/// 判断微信相关进程是否仍在运行。
pub fn is_wechat_running() -> bool {
    for image in ["WeChat.exe", "Weixin.exe"] {
        if process_running(image) {
            return true;
        }
    }
    false
}

fn process_running(image: &str) -> bool {
    let output = Command::new("tasklist")
        .args(["/FI", &format!("IMAGENAME eq {image}"), "/FO", "CSV", "/NH"])
        .output();
    match output {
        Ok(out) => {
            let text = String::from_utf8_lossy(&out.stdout).to_lowercase();
            text.contains(&image.to_lowercase())
        }
        Err(_) => false,
    }
}

/// 读取固定磁盘列表（DriveType=3）。
#[cfg(windows)]
pub fn list_fixed_drives() -> Vec<String> {
    // 新版 Windows 11 可能没有 WMIC，直接调用 Win32，避免依赖命令行组件。
    let present = unsafe { GetLogicalDrives() };
    (0..26)
        .filter(|index| present & (1 << index) != 0)
        .map(|index| char::from(b'A' + index))
        .filter(|letter| {
            let root = [*letter as u16, b':' as u16, b'\\' as u16, 0];
            unsafe { GetDriveTypeW(root.as_ptr()) == 3 }
        })
        .map(|letter| format!("{letter}:"))
        .collect()
}

/// 非 Windows 平台没有 Windows 盘符。
#[cfg(not(windows))]
pub fn list_fixed_drives() -> Vec<String> {
    vec![]
}

/// 查询指定盘符可用字节数。
#[cfg(windows)]
pub fn free_bytes_on_drive(drive: &str) -> Option<u64> {
    let name = drive.trim_end_matches('\\').as_bytes();
    if name.len() != 2 || !name[0].is_ascii_alphabetic() || name[1] != b':' {
        return None;
    }
    let root = [name[0] as u16, b':' as u16, b'\\' as u16, 0];
    let mut available = 0;
    let result = unsafe {
        GetDiskFreeSpaceExW(
            root.as_ptr(),
            &mut available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (result != 0).then_some(available)
}

/// 非 Windows 平台无法查询 Windows 盘符。
#[cfg(not(windows))]
pub fn free_bytes_on_drive(_drive: &str) -> Option<u64> {
    None
}

#[derive(Debug, Serialize)]
pub struct SystemInfoPayload {
    pub os: serde_json::Value,
    pub cpu: serde_json::Value,
    pub disks: serde_json::Value,
    pub displays: serde_json::Value,
    pub hostname: String,
}

/// 通过 PowerShell CIM 采集非敏感系统信息快照。
pub fn load_system_info() -> Result<SystemInfoPayload, String> {
    let script = r#"
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
$ErrorActionPreference = 'Stop'
$os = Get-CimInstance Win32_OperatingSystem | Select-Object Caption,Version,OSArchitecture,@{Name='LastBootUpTime';Expression={$_.LastBootUpTime.ToString('o')}},TotalVisibleMemorySize,FreePhysicalMemory
$cpu = Get-CimInstance Win32_Processor | Select-Object -First 1 Name,NumberOfCores,NumberOfLogicalProcessors,CurrentClockSpeed,LoadPercentage
$disks = Get-CimInstance Win32_LogicalDisk -Filter "DriveType=3" | Select-Object DeviceID,FileSystem,Size,FreeSpace
$displays = Get-CimInstance Win32_VideoController | Select-Object Name,CurrentHorizontalResolution,CurrentVerticalResolution,CurrentRefreshRate
@{ os=$os; cpu=$cpu; disks=@($disks); displays=@($displays) } | ConvertTo-Json -Depth 5 -Compress
"#;
    let output = Command::new("powershell")
        .args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            script,
        ])
        .output()
        .map_err(|err| format!("启动 PowerShell 失败: {err}"))?;
    if !output.status.success() {
        return Err(format!(
            "PowerShell 退出异常: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let value: serde_json::Value = serde_json::from_str(text.trim())
        .map_err(|err| format!("解析系统信息 JSON 失败: {err}"))?;
    Ok(SystemInfoPayload {
        os: value.get("os").cloned().unwrap_or(serde_json::Value::Null),
        cpu: value.get("cpu").cloned().unwrap_or(serde_json::Value::Null),
        disks: value
            .get("disks")
            .cloned()
            .unwrap_or_else(|| serde_json::json!([])),
        displays: value
            .get("displays")
            .cloned()
            .unwrap_or_else(|| serde_json::json!([])),
        hostname: hostname(),
    })
}

fn hostname() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "unknown".into())
}

/// Returns the crate identifier for early workspace smoke checks.
pub fn crate_id() -> &'static str {
    "c_drive_manager_windows_api"
}
