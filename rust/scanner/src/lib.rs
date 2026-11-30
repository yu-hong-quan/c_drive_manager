//! 通用受控目录扫描：只遍历明确根路径，跳过软链接与无法访问项。

use serde::Serialize;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScannedFile {
    pub path: String,
    pub bytes: u64,
    pub modified_ms: u64,
}

/// 核对清理计划仍指向扫描时的普通文件，跳过大小或时间已变化的文件。
pub fn matches_scan(path: &Path, bytes: u64, modified_ms: Option<u64>) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    meta.is_file()
        && !is_reparse_point(&meta)
        && meta.len() == bytes
        && modified_ms
            .filter(|value| *value > 0)
            .is_none_or(|value| system_time_to_ms(meta.modified().ok()) == value)
}

/// 扫描强度与性能相关选项，由设置页透传到引擎。
#[derive(Debug, Clone)]
pub struct ScanOptions {
    pub skip_larger_than_bytes: Option<u64>,
    pub max_files_per_root: Option<usize>,
    pub yield_every: usize,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            skip_larger_than_bytes: Some(200 * 1024 * 1024),
            max_files_per_root: Some(50_000),
            yield_every: 250,
        }
    }
}

/// 在给定根目录集合内扫描普通文件。
///
/// `account_boundary` 若提供，则要求所有路径都落在该前缀下，防止越界。
pub fn scan_roots(
    roots: &[PathBuf],
    account_boundary: Option<&Path>,
    should_cancel: &dyn Fn() -> bool,
    options: &ScanOptions,
) -> (Vec<ScannedFile>, u64, u32) {
    let mut files = Vec::new();
    let mut bytes = 0u64;
    let mut skipped = 0u32;
    let mut visited_dirs = HashSet::new();

    for root in roots {
        if should_cancel() {
            break;
        }
        let Ok(root_meta) = fs::symlink_metadata(root) else {
            continue;
        };
        if !root_meta.is_dir() || is_reparse_point(&root_meta) {
            skipped += 1;
            continue;
        }
        if let Some(boundary) = account_boundary {
            if !is_under(root, boundary) {
                skipped += 1;
                continue;
            }
        }
        if root.parent().is_none() || !root.is_absolute() {
            skipped += 1;
            continue;
        }

        let mut stack = vec![root.clone()];
        let mut root_files = 0usize;
        while let Some(current) = stack.pop() {
            if should_cancel() {
                break;
            }
            if let Some(max) = options.max_files_per_root {
                if root_files >= max {
                    skipped += 1;
                    break;
                }
            }
            // TEMP 与 TMP 常指向同一个目录，嵌套扫描根也会被枚举到。
            let key = if cfg!(windows) {
                current
                    .to_string_lossy()
                    .replace('/', "\\")
                    .trim_end_matches('\\')
                    .to_lowercase()
            } else {
                current.to_string_lossy().into_owned()
            };
            if !visited_dirs.insert(key) {
                continue;
            }
            let entries = match fs::read_dir(&current) {
                Ok(entries) => entries,
                Err(_) => {
                    skipped += 1;
                    continue;
                }
            };
            for entry in entries.flatten() {
                if should_cancel() {
                    break;
                }
                if options
                    .max_files_per_root
                    .is_some_and(|max| root_files >= max)
                {
                    skipped += 1;
                    break;
                }
                let path = entry.path();
                let meta = match entry.metadata() {
                    Ok(meta) => meta,
                    Err(_) => {
                        skipped += 1;
                        continue;
                    }
                };
                if is_reparse_point(&meta) {
                    skipped += 1;
                    continue;
                }
                if meta.is_dir() {
                    stack.push(path);
                    continue;
                }
                if meta.is_file() {
                    let size = meta.len();
                    if let Some(limit) = options.skip_larger_than_bytes {
                        if size > limit {
                            // 超大文件仍计入占用，但不进入可勾选明细，避免 UI/清理过重。
                            bytes += size;
                            skipped += 1;
                            continue;
                        }
                    }
                    root_files += 1;
                    bytes += size;
                    files.push(ScannedFile {
                        path: path.to_string_lossy().replace('/', "\\"),
                        bytes: size,
                        modified_ms: system_time_to_ms(meta.modified().ok()),
                    });
                    if options.yield_every > 0 && root_files % options.yield_every == 0 {
                        std::thread::yield_now();
                    }
                }
            }
        }
    }

    files.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    (files, bytes, skipped)
}

fn is_under(path: &Path, boundary: &Path) -> bool {
    // 使用规范路径和组件边界，避免同名前缀目录及重解析点绕过账号范围。
    match (path.canonicalize(), boundary.canonicalize()) {
        (Ok(path), Ok(boundary)) => path.starts_with(boundary),
        _ => false,
    }
}

fn is_reparse_point(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // 目录联接不一定报告为符号链接，两者都可能跨卷或形成循环。
        meta.file_attributes() & 0x0400 != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

fn system_time_to_ms(time: Option<SystemTime>) -> u64 {
    time.and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn crate_id() -> &'static str {
    "c_drive_manager_scanner"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_and_nested_roots_count_each_file_once() {
        let root = std::env::temp_dir().join(format!("cdm-scan-{}", std::process::id()));
        let child = root.join("temp");
        fs::create_dir_all(&child).unwrap();
        fs::write(child.join("sample.tmp"), b"fixture").unwrap();

        // TEMP 和 TMP 可能相同，也可能一个是另一个的子目录。
        let (files, bytes, skipped) = scan_roots(
            &[child, root.clone(), root.clone()],
            None,
            &|| false,
            &ScanOptions::default(),
        );
        assert_eq!((files.len(), bytes, skipped), (1, 7, 0));
        fs::remove_dir_all(root).unwrap();
    }
}
