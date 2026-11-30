//! 应用迁移事务：生成计划、复制校验、源目录改名与目录联接。

use c_drive_manager_app_inventory::{scan_target_volumes, MigratableApp, MigrationTargetVolume};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::io;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

// 同一窗口的执行与恢复共享临界区，避免同时操作同一个源目录。
static MIGRATION_LOCK: Mutex<()> = Mutex::new(());

/// 创建迁移计划的请求体。
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatePlanRequest {
    pub apps: Vec<MigratableApp>,
    pub target: MigrationTargetVolume,
}

/// 执行单个应用迁移的请求体。
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecuteAppRequest {
    pub plan_id: String,
    pub app: MigratableApp,
    pub target_drive: String,
    pub target_root_path: Option<String>,
    /// 可选：指向 c_manager_helper.exe，用于普通 mklink 失败后创建联接。
    pub helper_path: Option<String>,
}

/// 计划创建结果。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatePlanResult {
    pub plan: MigrationPlan,
    pub blockers: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MigrationPlan {
    pub id: String,
    pub target_drive: String,
    pub apps: Vec<MigratableApp>,
    pub total_bytes: u64,
    pub created_at: String,
    pub transaction_path: String,
}

/// 单应用执行结果。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecuteAppResult {
    pub app_name: String,
    pub success: bool,
    pub message: String,
    pub backup_path: Option<String>,
    pub target_path: Option<String>,
}

/// 在重命名源目录之前落盘，供程序重启后恢复原安装目录。
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingMigration {
    pub id: String,
    pub app_name: String,
    pub source: PathBuf,
    pub backup: PathBuf,
    pub target: PathBuf,
}

/// 列出尚未完成或回滚的目录切换记录。
pub fn pending_migrations() -> Result<Vec<PendingMigration>, String> {
    let root = pending_root()?;
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        Err(err) => return Err(err.to_string()),
    };
    let mut records = Vec::new();
    for entry in entries {
        let path = entry.map_err(|err| err.to_string())?.path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("json") {
            continue;
        }
        let raw = fs::read(&path).map_err(|err| err.to_string())?;
        let record: PendingMigration =
            serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
        if path.file_stem().and_then(|name| name.to_str()) == Some(&record.id) {
            records.push(record);
        }
    }
    records.sort_by(|a, b| b.id.cmp(&a.id));
    Ok(records)
}

/// 恢复原安装路径。迁移目标可能已经包含新数据，因此保留目标副本。
pub fn recover_migration(id: &str) -> Result<(), String> {
    let _guard = MIGRATION_LOCK.lock().map_err(|err| err.to_string())?;
    let path = pending_path(id)?;
    let data = fs::read(&path).map_err(|err| err.to_string())?;
    let record: PendingMigration = serde_json::from_slice(&data).map_err(|err| err.to_string())?;
    if record.id != id {
        return Err("恢复记录与任务编号不一致".into());
    }
    if !record.backup.exists() {
        // 崩溃可能发生在重命名前，或回滚完成后但记录尚未移除。
        if fs::symlink_metadata(&record.source)
            .is_ok_and(|meta| meta.is_dir() && !is_reparse_point(&meta))
        {
            return fs::remove_file(path).map_err(|err| err.to_string());
        }
        return Err("原目录和备份未就绪，请检查磁盘连接".into());
    }
    if is_app_running(&record.source.to_string_lossy())?
        || is_app_running(&record.target.to_string_lossy())?
    {
        return Err("请先退出应用，再恢复原安装目录".into());
    }
    if fs::symlink_metadata(&record.source).is_ok_and(|meta| is_reparse_point(&meta)) {
        let source = record
            .source
            .canonicalize()
            .map_err(|_| "无法确认原目录联接，请检查目标盘连接")?;
        let target = record
            .target
            .canonicalize()
            .map_err(|_| "无法读取迁移目标，请检查目标盘连接")?;
        if source != target {
            return Err("原路径已指向其他目录，无法自动恢复".into());
        }
    }
    rollback_app(&record.source, &record.backup, &record.target, false)
        .map_err(|err| format!("恢复原目录失败：{err}"))?;
    fs::remove_file(path).map_err(|err| err.to_string())
}

/// 校验并写入迁移事务计划 JSON。
pub fn create_plan(request: CreatePlanRequest) -> Result<CreatePlanResult, String> {
    let mut blockers = Vec::new();
    let mut warnings = Vec::new();
    let total_bytes = request.apps.iter().map(|app| app.size_bytes).sum::<u64>();

    if request.apps.is_empty() {
        blockers.push("请选择至少一个可迁移应用".into());
    }
    if request
        .apps
        .iter()
        .any(|app| !matches!(app.compatibility.as_str(), "movable" | "caution"))
    {
        blockers.push("计划包含不支持迁移的应用".into());
    }
    if !is_usable_target(&request.target) {
        blockers.push("目标盘必须是非 C 盘的本地固定 NTFS 卷".into());
    }
    if request.target.free_bytes <= ((total_bytes as f64) * 1.15) as u64 {
        blockers.push("目标盘剩余空间不足，需预留至少 15% 校验空间".into());
    }
    if request.apps.iter().any(|app| app.running) {
        warnings.push("存在运行中的应用，执行迁移前需要先正常退出".into());
    }
    if request
        .apps
        .iter()
        .any(|app| app.compatibility == "caution")
    {
        warnings.push("包含“需谨慎”应用，执行前应展开查看风险说明".into());
    }

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|err| err.to_string())?;
    let id = format!("move-{}", now.as_millis());
    let created_at = chrono_like_iso(now.as_millis());
    let transaction_path = transaction_file_path(&id)?;

    let plan = MigrationPlan {
        id: id.clone(),
        target_drive: request.target.drive.clone(),
        apps: request.apps.clone(),
        total_bytes,
        created_at: created_at.clone(),
        transaction_path: transaction_path.clone(),
    };

    let payload = json!({
        "id": id,
        "status": if blockers.is_empty() { "planned" } else { "blocked" },
        "createdAt": created_at,
        "targetDrive": request.target.drive,
        "totalBytes": total_bytes,
        "transactionPath": transaction_path,
        "blockers": blockers,
        "warnings": warnings,
        "apps": request.apps,
        "recipe": [
            "validate-target-volume",
            "request-app-exit",
            "copy-to-target-temp",
            "verify-file-count-size",
            "rename-source-to-backup",
            "create-directory-junction",
            "verify-original-path",
            "retain-source-backup",
        ],
    });

    if let Some(parent) = Path::new(&transaction_path).parent() {
        fs::create_dir_all(parent).map_err(|err| format!("创建事务目录失败: {err}"))?;
    }
    save_json(Path::new(&transaction_path), &payload)
        .map_err(|err| format!("写入迁移计划失败: {err}"))?;

    Ok(CreatePlanResult {
        plan,
        blockers,
        warnings,
    })
}

/// 执行单个应用迁移（复制→校验→备份改名→联接）。
pub fn execute_app(request: ExecuteAppRequest) -> ExecuteAppResult {
    match execute_app_inner(&request) {
        Ok((backup, target, message)) => ExecuteAppResult {
            app_name: request.app.name,
            success: true,
            message,
            backup_path: Some(backup),
            target_path: Some(target),
        },
        Err(message) => ExecuteAppResult {
            app_name: request.app.name,
            success: false,
            message,
            backup_path: None,
            target_path: None,
        },
    }
}

/// 将执行摘要追加到事务 JSON。
pub fn append_execution_log(
    transaction_path: &str,
    migrated: &[String],
    failed: &[String],
    messages: &[String],
    cancelled: bool,
) -> Result<(), String> {
    let raw =
        fs::read_to_string(transaction_path).map_err(|err| format!("读取事务文件失败: {err}"))?;
    let mut data: Value =
        serde_json::from_str(&raw).map_err(|err| format!("解析事务文件失败: {err}"))?;
    let status = if cancelled {
        "cancelled"
    } else if failed.is_empty() {
        "migrated"
    } else if migrated.is_empty() {
        "failed"
    } else {
        "partial"
    };
    data["status"] = json!(status);
    data["executedAt"] = json!(chrono_like_iso(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    ));
    data["migrated"] = json!(migrated);
    data["failed"] = json!(failed);
    data["messages"] = json!(messages);
    save_json(Path::new(transaction_path), &data).map_err(|err| format!("写入执行日志失败: {err}"))
}

fn execute_app_inner(request: &ExecuteAppRequest) -> Result<(String, String, String), String> {
    let _guard = MIGRATION_LOCK.lock().map_err(|err| err.to_string())?;
    let app = &request.app;
    let pending = prepare_record(request)?;
    let source = PathBuf::from(&app.install_path);
    let source_meta = fs::symlink_metadata(&source)
        .map_err(|_| format!("原安装目录不存在：{}", app.install_path))?;
    if !source_meta.is_dir() {
        return Err(format!("原安装目录不存在：{}", app.install_path));
    }
    if !matches!(app.compatibility.as_str(), "movable" | "caution")
        || !source.is_absolute()
        || source.parent().is_none()
        || is_reparse_point(&source_meta)
    {
        return Err("当前安装目录不支持迁移，请重新扫描应用".into());
    }
    if is_app_running(&app.install_path)? {
        return Err(format!("应用仍在运行，请退出后再迁移：{}", app.name));
    }

    let target_root =
        normalize_target_root(request.target_root_path.as_deref(), &request.target_drive)?;
    // 执行时重新查询卷，计划创建后目标盘可能已离线或空间已改变。
    let volume = scan_target_volumes()?
        .into_iter()
        .find(|volume| {
            volume.drive.eq_ignore_ascii_case(&request.target_drive) && is_usable_target(volume)
        })
        .ok_or("目标盘已离线或不是本地固定 NTFS 卷")?;
    let source_stats = directory_stats(&source)?;
    if volume.free_bytes < source_stats.1.saturating_add(source_stats.1 / 7) {
        return Err("目标盘剩余空间不足".into());
    }
    let folder_name = source_folder_name(&app.install_path, &app.name);
    let target_dir = PathBuf::from(format!("{target_root}\\{folder_name}"));
    let temp_dir = PathBuf::from(format!(
        "{}.copying-{}",
        target_dir.to_string_lossy(),
        request.plan_id
    ));
    let backup_dir = PathBuf::from(format!(
        "{}.cdm-backup-{}",
        app.install_path, request.plan_id
    ));

    if target_dir.exists() {
        return Err(format!("目标目录已存在：{}", target_dir.display()));
    }
    if backup_dir.exists() {
        return Err(format!("备份目录已存在：{}", backup_dir.display()));
    }
    validate_target_ancestors(Path::new(&target_root))?;
    fs::create_dir_all(&target_root).map_err(|err| format!("创建目标根目录失败: {err}"))?;
    if temp_dir.exists() {
        fs::remove_dir_all(&temp_dir).map_err(|err| format!("清理临时目录失败: {err}"))?;
    }

    let stage = (|| {
        let copy_code = robocopy(&source, &temp_dir)?;
        if copy_code > 7 {
            return Err(format!("复制失败，Robocopy 退出码：{copy_code}"));
        }
        let source_stats = directory_stats(&source)?;
        let target_stats = directory_stats(&temp_dir)?;
        if source_stats != target_stats {
            return Err(format!(
                "复制校验失败：源 {} 个文件 / {} 字节，目标 {} 个文件 / {} 字节",
                source_stats.0, source_stats.1, target_stats.0, target_stats.1
            ));
        }
        save_json(
            &pending,
            &PendingMigration {
                id: pending.file_stem().unwrap().to_string_lossy().into_owned(),
                app_name: app.name.clone(),
                source: source.clone(),
                backup: backup_dir.clone(),
                target: target_dir.clone(),
            },
        )
        .map_err(|err| format!("写入迁移恢复记录失败：{err}"))?;
        fs::rename(&source, &backup_dir).map_err(|err| format!("创建备份失败: {err}"))
    })();
    if let Err(err) = stage {
        let _ = fs::remove_dir_all(&temp_dir);
        let _ = fs::remove_file(&pending);
        return Err(err);
    }

    let mut target_promoted = false;
    let result = (|| {
        fs::rename(&temp_dir, &target_dir).map_err(|err| format!("提升目标目录失败: {err}"))?;
        target_promoted = true;
        create_junction(
            &app.install_path,
            &target_dir.to_string_lossy(),
            request.helper_path.as_deref(),
        )?;
        if source
            .canonicalize()
            .ok()
            .zip(target_dir.canonicalize().ok())
            .is_none_or(|(source, target)| source != target)
        {
            return Err(format!("目录联接创建失败：{}", app.name));
        }
        Ok(())
    })();

    if let Err(err) = result {
        if let Err(rollback) = rollback_app(&source, &backup_dir, &target_dir, target_promoted) {
            return Err(format!(
                "{err}。自动回滚失败：{rollback}。原始备份位于 {}",
                backup_dir.display()
            ));
        }
        let _ = fs::remove_dir_all(&temp_dir);
        let _ = fs::remove_file(&pending);
        return Err(err);
    }

    fs::remove_file(&pending).map_err(|err| format!("目录已迁移，但无法关闭恢复记录：{err}"))?;
    Ok((
        backup_dir.to_string_lossy().to_string(),
        target_dir.to_string_lossy().to_string(),
        format!("{} 已迁移，备份保留在 {}", app.name, backup_dir.display()),
    ))
}

fn pending_root() -> Result<PathBuf, String> {
    let plan = PathBuf::from(transaction_file_path("pending")?);
    Ok(plan.with_extension(""))
}

fn pending_path(id: &str) -> Result<PathBuf, String> {
    if id.is_empty()
        || !id
            .bytes()
            .all(|value| value.is_ascii_digit() || value == b'-')
    {
        return Err("无效的恢复任务编号".into());
    }
    Ok(pending_root()?.join(format!("{id}.json")))
}

fn prepare_record(request: &ExecuteAppRequest) -> Result<PathBuf, String> {
    let timestamp = request
        .plan_id
        .strip_prefix("move-")
        .filter(|id| !id.is_empty() && id.bytes().all(|value| value.is_ascii_digit()))
        .ok_or("无效的迁移计划编号")?;
    let raw = fs::read(transaction_file_path(&request.plan_id)?).map_err(|err| err.to_string())?;
    let plan: MigrationPlan = serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    let position = plan
        .apps
        .iter()
        .position(|app| app.id == request.app.id && app.install_path == request.app.install_path)
        .ok_or("迁移计划中没有这个应用")?;
    if !plan
        .target_drive
        .eq_ignore_ascii_case(&request.target_drive)
    {
        return Err("目标盘已变更，请重新生成迁移计划".into());
    }
    let path = pending_path(&format!("{timestamp}-{position}"))?;
    if path.exists() {
        return Err("存在待恢复的迁移任务，请先恢复原安装目录".into());
    }
    Ok(path)
}

// 恢复记录与计划使用原子替换，避免中断后留下半份 JSON。
fn save_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut file = fs::File::create(&temporary)?;
    let data = serde_json::to_vec_pretty(value)?;
    file.write_all(&data)?;
    file.sync_all()?;
    drop(file);
    fs::rename(temporary, path)
}

fn is_usable_target(target: &MigrationTargetVolume) -> bool {
    target.drive.to_uppercase() != "C:" && target.file_system.eq_ignore_ascii_case("NTFS")
}

fn transaction_file_path(id: &str) -> Result<String, String> {
    let appdata = std::env::var("APPDATA")
        .or_else(|_| std::env::var("USERPROFILE").map(|p| format!("{p}\\AppData\\Roaming")))
        .map_err(|_| "无法解析 APPDATA".to_string())?;
    Ok(format!(
        "{appdata}\\CDriveManager\\migration_transactions\\{id}.json"
    ))
}

fn normalize_target_root(value: Option<&str>, target_drive: &str) -> Result<String, String> {
    let drive = if target_drive.ends_with(':') {
        target_drive.to_string()
    } else {
        format!("{target_drive}:")
    };
    let raw = match value {
        Some(v) if !v.trim().is_empty() => v.trim().replace('/', "\\"),
        _ => format!("{drive}\\CDriveManager\\MigratedApps"),
    };
    let normalized = if raw.contains(':') {
        raw
    } else {
        join_windows_path(&drive, &raw)
    };
    if !normalized
        .to_lowercase()
        .starts_with(&format!("{}\\", drive.to_lowercase()))
        || !Path::new(&normalized).is_absolute()
        || normalized
            .split('\\')
            .any(|part| part == "." || part == "..")
        || Path::new(&normalized)
            .components()
            .skip(1)
            .any(|component| matches!(component, Component::Prefix(_)))
    {
        return Err(format!("目标文件夹必须位于 {drive} 盘内：{normalized}"));
    }
    Ok(normalized)
}

fn validate_target_ancestors(target: &Path) -> Result<(), String> {
    // 禁止目标路径经由联接或挂载点写入其他卷。
    for ancestor in target.ancestors() {
        match fs::symlink_metadata(ancestor) {
            Ok(meta) if is_reparse_point(&meta) || !meta.is_dir() => {
                return Err(format!(
                    "目标目录包含联接或普通文件：{}",
                    ancestor.display()
                ));
            }
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(format!("无法检查目标目录：{err}")),
        }
    }
    Ok(())
}

fn source_folder_name(install_path: &str, fallback: &str) -> String {
    let normalized = install_path
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_string();
    let folder = normalized
        .rsplit('\\')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback);
    safe_file_name(folder)
}

fn safe_file_name(value: &str) -> String {
    let sanitized: String = value
        .chars()
        .map(|ch| match ch {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let trimmed = sanitized.trim();
    if trimmed.is_empty() {
        "app".into()
    } else {
        trimmed.to_string()
    }
}

fn join_windows_path(root: &str, child: &str) -> String {
    let root = root.trim().replace('/', "\\");
    let child = child.trim().replace('/', "\\");
    if root.ends_with('\\') {
        format!("{root}{child}")
    } else {
        format!("{root}\\{child}")
    }
}

fn is_app_running(install_path: &str) -> Result<bool, String> {
    let boundary = format!("{}\\", install_path.trim_end_matches('\\'));
    let escaped = boundary.to_lowercase().replace('\'', "''");
    let script = format!(
        "$path = '{escaped}'; $count = @(Get-CimInstance Win32_Process | Where-Object {{ $_.ExecutablePath -and $_.ExecutablePath.ToLowerInvariant().StartsWith($path) }}).Count; Write-Output $count"
    );
    let output = Command::new("powershell")
        .args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &script,
        ])
        .output()
        .map_err(|err| format!("检测运行状态失败: {err}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(stdout.trim().parse::<u32>().unwrap_or(0) > 0)
}

fn robocopy(source: &Path, target: &Path) -> Result<i32, String> {
    let status = Command::new("robocopy")
        .args([
            source.to_string_lossy().as_ref(),
            target.to_string_lossy().as_ref(),
            "/E",
            "/COPY:DAT",
            "/DCOPY:DAT",
            "/R:1",
            "/W:1",
            "/XJ",
            "/NFL",
            "/NDL",
            "/NP",
        ])
        .status()
        .map_err(|err| format!("启动 Robocopy 失败: {err}"))?;
    Ok(status.code().unwrap_or(16))
}

fn directory_stats(path: &Path) -> Result<(u64, u64), String> {
    let mut files = 0u64;
    let mut bytes = 0u64;
    visit_files(path, &mut |meta| {
        files += 1;
        bytes += meta.len();
    })?;
    Ok((files, bytes))
}

fn visit_files(path: &Path, on_file: &mut dyn FnMut(fs::Metadata)) -> Result<(), String> {
    let entries = fs::read_dir(path).map_err(|err| format!("读取目录失败: {err}"))?;
    for entry in entries.flatten() {
        let path = entry.path();
        let meta = match entry.metadata() {
            Ok(meta) => meta,
            Err(_) => continue,
        };
        if meta.is_dir() {
            // 不跟随目录联接，避免统计到迁移后的环。
            if is_reparse_point(&meta) {
                continue;
            }
            visit_files(&path, on_file)?;
        } else if meta.is_file() {
            on_file(meta);
        }
    }
    Ok(())
}

fn is_reparse_point(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        false
    }
}

fn create_junction(
    link_path: &str,
    target_path: &str,
    helper_path: Option<&str>,
) -> Result<(), String> {
    if try_mklink(link_path, target_path) {
        return Ok(());
    }
    if let Some(helper) = helper_path.filter(|p| !p.trim().is_empty()) {
        if run_helper_junction(helper, link_path, target_path, false) {
            return Ok(());
        }
        if run_helper_junction(helper, link_path, target_path, true) {
            return Ok(());
        }
    }
    Err(format!("目录联接创建失败：{link_path}"))
}

fn try_mklink(link_path: &str, target_path: &str) -> bool {
    let status = Command::new("cmd")
        .args(["/C", "mklink", "/J", link_path, target_path])
        .status();
    matches!(status, Ok(s) if s.success()) && Path::new(link_path).exists()
}

fn run_helper_junction(helper: &str, link_path: &str, target_path: &str, elevate: bool) -> bool {
    let payload = json!({
        "method": "create_junction",
        "linkPath": link_path,
        "targetPath": target_path,
    })
    .to_string();

    if !elevate {
        let output = Command::new(helper).args(["--request", &payload]).output();
        return matches!(output, Ok(out) if {
            let text = String::from_utf8_lossy(&out.stdout);
            text.contains("\"ok\":true") || text.contains("\"ok\": true")
        }) && Path::new(link_path).exists();
    }

    // 与 Flutter ElevationHelper 一致：UAC RunAs，并把 stdout 重定向到临时文件。
    let out_file = std::env::temp_dir().join(format!(
        "cdm_helper_{}.json",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    ));
    let helper_q = helper.replace('\'', "''");
    let payload_q = payload.replace('\'', "''");
    let out_q = out_file.to_string_lossy().replace('\'', "''");
    let script = format!(
        "Start-Process -FilePath '{helper_q}' -ArgumentList '--request','{payload_q}' -Verb RunAs -Wait -RedirectStandardOutput '{out_q}'"
    );
    let _ = Command::new("powershell")
        .args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &script,
        ])
        .status();
    let ok = Path::new(link_path).exists();
    let _ = fs::remove_file(&out_file);
    ok
}

fn rollback_app(
    source_path: &Path,
    backup_dir: &Path,
    target_dir: &Path,
    target_promoted: bool,
) -> io::Result<()> {
    match fs::symlink_metadata(source_path) {
        Ok(meta) if is_reparse_point(&meta) => fs::remove_dir(source_path)?,
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "原路径已被占用",
            ))
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    // 先恢复原路径，再删除已经复制的目录；回滚失败时保留两份数据。
    fs::rename(backup_dir, source_path)?;
    if target_promoted && target_dir.exists() {
        fs::remove_dir_all(target_dir)?;
    }
    Ok(())
}

fn chrono_like_iso(millis: u128) -> String {
    // 使用可被 Dart DateTime.tryParse / 毫秒解析兼容的时间标记。
    format!("{millis}")
}

#[allow(dead_code)]
fn io_err(err: io::Error) -> String {
    err.to_string()
}

/// 供烟雾测试使用。
pub fn crate_id() -> &'static str {
    "c_drive_manager_migrator"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_rollback_keeps_both_copies() {
        let dir = std::env::temp_dir().join(format!("cdm-rollback-{}", std::process::id()));
        let source = dir.join("source");
        let backup = dir.join("backup");
        let target = dir.join("target");
        for path in [&source, &backup, &target] {
            fs::create_dir_all(path).unwrap();
        }
        // 模拟原路径被其他程序重建，回滚必须保留备份和已复制目录。
        assert!(rollback_app(&source, &backup, &target, true).is_err());
        assert!(backup.is_dir() && target.is_dir());
        fs::remove_dir(&source).unwrap();
        rollback_app(&source, &backup, &target, false).unwrap();
        assert!(source.is_dir() && target.is_dir());
        assert!(!backup.exists());
        fs::remove_dir_all(dir).unwrap();
    }
}
