import 'dart:convert';
import 'dart:io';

import '../../native/native_bridge.dart';

enum AppCompatibility { movable, caution, unsupported }

/// Desktop app discovered from Windows uninstall registry entries.
class MigratableApp {
  const MigratableApp({
    required this.id,
    required this.name,
    required this.version,
    required this.publisher,
    required this.bitness,
    required this.installPath,
    required this.executablePath,
    required this.sizeBytes,
    required this.running,
    required this.compatibility,
    required this.reasons,
  });

  final String id;
  final String name;
  final String version;
  final String publisher;
  final String bitness;
  final String installPath;
  final String executablePath;
  final int sizeBytes;
  final bool running;
  final AppCompatibility compatibility;
  final List<String> reasons;

  bool get selectable => compatibility != AppCompatibility.unsupported;

  Map<String, dynamic> toJson() => {
    'id': id,
    'name': name,
    'version': version,
    'publisher': publisher,
    'bitness': bitness,
    'installPath': installPath,
    'executablePath': executablePath,
    'sizeBytes': sizeBytes,
    'running': running,
    'compatibility': compatibility.name,
    'reasons': reasons,
  };
}

/// Fixed local volume that can be evaluated as a migration target.
class MigrationTargetVolume {
  const MigrationTargetVolume({
    required this.drive,
    required this.fileSystem,
    required this.totalBytes,
    required this.freeBytes,
  });

  final String drive;
  final String fileSystem;
  final int totalBytes;
  final int freeBytes;

  bool get usable =>
      drive.toUpperCase() != 'C:' && fileSystem.toUpperCase() == 'NTFS';

  Map<String, dynamic> toJson() => {
    'drive': drive,
    'fileSystem': fileSystem,
    'totalBytes': totalBytes,
    'freeBytes': freeBytes,
  };
}

/// Stored transaction preview for a migration request.
class MigrationPlan {
  const MigrationPlan({
    required this.id,
    required this.targetDrive,
    required this.apps,
    required this.totalBytes,
    required this.createdAt,
    required this.transactionPath,
  });

  final String id;
  final String targetDrive;
  final List<MigratableApp> apps;
  final int totalBytes;
  final DateTime createdAt;
  final String transactionPath;
}

/// Result shown after the user creates a guarded migration transaction plan.
class MigrationPlanResult {
  const MigrationPlanResult({
    required this.plan,
    required this.blockers,
    required this.warnings,
  });

  final MigrationPlan plan;
  final List<String> blockers;
  final List<String> warnings;
}

/// User-confirmed execution options that must stay outside the immutable plan.
class MigrationRunOptions {
  const MigrationRunOptions({
    required this.targetRootPath,
    this.desktopShortcutAppIds = const {},
  });

  final String targetRootPath;
  final Set<String> desktopShortcutAppIds;
}

/// Progress update emitted while a transaction is moving app directories.
class MigrationProgress {
  const MigrationProgress({required this.value, required this.message});

  final double value;
  final String message;
}

/// Final execution summary for a migration transaction.
class MigrationExecutionResult {
  const MigrationExecutionResult({
    required this.migrated,
    required this.failed,
    required this.messages,
    this.cancelled = false,
  });

  final List<String> migrated;
  final List<String> failed;
  final List<String> messages;
  final bool cancelled;

  bool get hasFailure => failed.isNotEmpty;
}

/// 迁移中断后可恢复的应用记录。
class PendingMigration {
  const PendingMigration({required this.id, required this.appName});

  final String id;
  final String appName;
}

/// 扫描 C 盘非系统 Win32 应用并创建本地优先事务计划。
/// 只读盘点可回退到 PowerShell，迁移与恢复由 Rust 引擎执行。
class AppMigrationService {
  Future<List<MigratableApp>> scanApps() async {
    if (NativeBridge.isAvailable) {
      try {
        final payload = _asMap(
          await NativeBridge.callAsync('migration.scan_apps'),
        );
        final apps = <MigratableApp>[];
        final seen = <String>{};
        for (final item in _asList(payload['apps'])) {
          final app = _appFromJson(_asMap(item));
          if (app == null) continue;
          final key =
              '${app.name.toLowerCase()}\u0000${app.installPath.toLowerCase()}';
          if (seen.add(key)) apps.add(app);
        }
        apps.sort((a, b) => b.sizeBytes.compareTo(a.sizeBytes));
        return apps;
      } on Object {
        // FFI 失败时回退 Dart，保证迁移页仍可用。
      }
    }
    return _scanAppsDart();
  }

  Future<List<MigrationTargetVolume>> scanTargetVolumes() async {
    if (NativeBridge.isAvailable) {
      try {
        final payload = _asMap(
          await NativeBridge.callAsync('migration.scan_targets'),
        );
        return _asList(payload['volumes'])
            .map((item) => _volumeFromJson(_asMap(item)))
            .whereType<MigrationTargetVolume>()
            .toList();
      } on Object {
        // 回退 Dart。
      }
    }
    return _scanTargetVolumesDart();
  }

  Future<MigrationPlanResult> createPlan({
    required List<MigratableApp> apps,
    required MigrationTargetVolume target,
  }) async {
    final raw = _asMap(
      await NativeBridge.callAsync('migration.create_plan', {
        'apps': [for (final app in apps) app.toJson()],
        'target': target.toJson(),
      }),
    );
    final plan = _asMap(raw['plan']);
    final createdAt = _string(plan['createdAt']);
    final millis = int.tryParse(createdAt);
    return MigrationPlanResult(
      plan: MigrationPlan(
        id: _string(plan['id']),
        targetDrive: _string(plan['targetDrive']),
        apps: apps,
        totalBytes: _parseInt(plan['totalBytes']),
        createdAt: millis == null
            ? DateTime.parse(createdAt)
            : DateTime.fromMillisecondsSinceEpoch(millis),
        transactionPath: _string(plan['transactionPath']),
      ),
      blockers: _asList(raw['blockers']).map((value) => '$value').toList(),
      warnings: _asList(raw['warnings']).map((value) => '$value').toList(),
    );
  }

  /// 获取可能在源目录改名后中断的迁移记录。
  Future<List<PendingMigration>> pendingMigrations() async {
    if (!NativeBridge.isAvailable) return const [];
    try {
      final raw = await NativeBridge.callAsync('migration.pending');
      return [
        for (final item in _asList(raw))
          PendingMigration(
            id: _string(_asMap(item)['id']),
            appName: _string(_asMap(item)['appName']),
          ),
      ];
    } on NativeApiException catch (error) {
      if (error.code == 'UNKNOWN_METHOD') return const [];
      rethrow;
    }
  }

  /// 恢复任务的原安装目录，保留迁移目标中的副本。
  Future<void> recoverMigration(String id) async {
    await NativeBridge.callAsync('migration.recover', {'id': id});
  }

  Future<List<MigratableApp>> _scanAppsDart() async {
    final payload = await _runPowerShell(_scanScript);
    final rawApps = _asList(payload['apps']);
    final apps = <MigratableApp>[];
    final seen = <String>{};

    for (final item in rawApps) {
      final app = _appFromJson(_asMap(item));
      if (app == null) continue;
      final key =
          '${app.name.toLowerCase()}\u0000${app.installPath.toLowerCase()}';
      if (seen.add(key)) {
        apps.add(app);
      }
    }
    apps.sort((a, b) => b.sizeBytes.compareTo(a.sizeBytes));
    return apps;
  }

  Future<List<MigrationTargetVolume>> _scanTargetVolumesDart() async {
    final payload = await _runPowerShell(_volumeScript);
    return _asList(payload['volumes'])
        .map((item) => _volumeFromJson(_asMap(item)))
        .whereType<MigrationTargetVolume>()
        .toList();
  }

  /// 按应用执行计划，在完成当前应用之后响应取消并保存已完成的结果。
  Future<MigrationExecutionResult> executePlan(
    MigrationPlan plan, {
    String? targetRootPath,
    Set<String> desktopShortcutAppIds = const {},
    void Function(MigrationProgress progress)? onProgress,
    bool Function()? shouldCancel,
  }) async {
    final migrated = <String>[];
    final failed = <String>[];
    final messages = <String>[];
    final helperPath = _resolveHelperPath();
    var cancelled = false;

    for (var i = 0; i < plan.apps.length; i++) {
      if (shouldCancel?.call() == true) {
        cancelled = true;
        messages.add('剩余 ${plan.apps.length - i} 个应用未执行。');
        break;
      }
      final app = plan.apps[i];
      final baseProgress = i / plan.apps.length;
      final stepSize = 1 / plan.apps.length;
      onProgress?.call(
        MigrationProgress(
          value: baseProgress,
          message: '正在处理第 ${i + 1} 个应用，共 ${plan.apps.length} 个：${app.name}',
        ),
      );

      final data = _asMap(
        await NativeBridge.callAsync('migration.execute_app', {
          'planId': plan.id,
          'app': app.toJson(),
          'targetDrive': plan.targetDrive,
          'targetRootPath': targetRootPath,
          'helperPath': helperPath,
        }),
      );
      final success = data['success'] == true;
      final message = _string(data['message'], fallback: app.name);
      if (success) {
        migrated.add(app.name);
        messages.add(message);
        if (desktopShortcutAppIds.contains(app.id)) {
          try {
            final targetPath = _string(data['targetPath']);
            if (targetPath.isNotEmpty) {
              final shortcutPath = await _createDesktopShortcut(
                app,
                targetPath,
              );
              messages.add('${app.name} 桌面快捷方式已创建：$shortcutPath');
            }
          } on Object catch (error) {
            messages.add('${app.name} 已迁移，但桌面快捷方式创建失败：$error');
          }
        }
      } else {
        failed.add(app.name);
        messages.add(message);
      }
      onProgress?.call(
        MigrationProgress(
          value: (baseProgress + stepSize).clamp(0.0, 1.0),
          message: success ? '${app.name} 迁移完成' : '${app.name} 迁移失败',
        ),
      );
    }

    try {
      await NativeBridge.callAsync('migration.append_log', {
        'transactionPath': plan.transactionPath,
        'migrated': migrated,
        'failed': failed,
        'messages': messages,
        'cancelled': cancelled,
      });
    } on Object {
      messages.add('迁移结果已返回，但事务摘要保存失败。');
    }

    if (!cancelled) {
      onProgress?.call(const MigrationProgress(value: 1, message: '迁移任务完成'));
    }
    return MigrationExecutionResult(
      migrated: migrated,
      failed: failed,
      messages: messages,
      cancelled: cancelled,
    );
  }

  String? _resolveHelperPath() {
    final exeDir = File(Platform.resolvedExecutable).parent.path;
    final candidates = <String>[
      '$exeDir\\c_manager_helper.exe',
      '${Directory.current.path}\\c_manager_helper.exe',
      '${Directory.current.parent.parent.path}\\target\\release\\c_manager_helper.exe',
      '${Directory.current.parent.parent.path}\\target\\debug\\c_manager_helper.exe',
    ];
    for (final path in candidates) {
      if (File(path).existsSync()) return path;
    }
    return null;
  }

  MigratableApp? _appFromJson(Map<String, dynamic> json) {
    final name = _string(json['name']);
    final path = _string(json['installPath']);
    if (name.isEmpty || path.isEmpty) return null;
    final reasons = _asList(json['reasons']).map((item) => '$item').toList();
    return MigratableApp(
      id: _string(json['id'], fallback: '$name|$path'),
      name: name,
      version: _string(json['version'], fallback: '未知'),
      publisher: _string(json['publisher'], fallback: '未知发布者'),
      bitness: _string(json['bitness'], fallback: '未知'),
      installPath: path,
      executablePath: _string(json['executablePath']),
      sizeBytes: _parseInt(json['sizeBytes']),
      running: json['running'] == true,
      compatibility: _compatibilityFrom(_string(json['compatibility'])),
      reasons: reasons.isEmpty ? ['未命中明确风险'] : reasons,
    );
  }

  MigrationTargetVolume? _volumeFromJson(Map<String, dynamic> json) {
    final drive = _string(json['drive']);
    if (drive.isEmpty) return null;
    return MigrationTargetVolume(
      drive: drive,
      fileSystem: _string(json['fileSystem'], fallback: '未知'),
      totalBytes: _parseInt(json['totalBytes']),
      freeBytes: _parseInt(json['freeBytes']),
    );
  }

  AppCompatibility _compatibilityFrom(String value) {
    return switch (value) {
      'movable' => AppCompatibility.movable,
      'caution' => AppCompatibility.caution,
      _ => AppCompatibility.unsupported,
    };
  }

  Future<Map<String, dynamic>> _runPowerShell(String script) async {
    // 回退扫描与 Rust 使用同一输出编码，避免把系统代码页猜成 UTF-8。
    const utf8Output =
        r'[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)';
    final result = await Process.run(
      'powershell',
      [
        '-NoProfile',
        '-ExecutionPolicy',
        'Bypass',
        '-Command',
        '$utf8Output\n$script',
      ],
      stdoutEncoding: utf8,
      stderrEncoding: utf8,
    );
    if (result.exitCode != 0) {
      throw AppMigrationException('应用迁移扫描失败：${result.stderr}');
    }
    return jsonDecode(result.stdout as String) as Map<String, dynamic>;
  }

  Future<String> _createDesktopShortcut(
    MigratableApp app,
    String targetPath,
  ) async {
    final executable = await _resolveShortcutExecutable(app, targetPath);
    if (executable == null) {
      throw AppMigrationException('未找到可用于创建快捷方式的 exe：${app.name}');
    }
    final desktop = await _desktopDirectory();
    final shortcut = '${desktop.path}\\${_safeFileName(app.name)}.lnk';
    final script = r'''
$shortcutPath = $args[0]
$targetPath = $args[1]
$workingDirectory = $args[2]
$shell = New-Object -ComObject WScript.Shell
$shortcut = $shell.CreateShortcut($shortcutPath)
$shortcut.TargetPath = $targetPath
$shortcut.WorkingDirectory = $workingDirectory
$shortcut.Save()
''';
    final result = await Process.run('powershell', [
      '-NoProfile',
      '-ExecutionPolicy',
      'Bypass',
      '-Command',
      script,
      shortcut,
      executable.path,
      executable.parent.path,
    ]);
    if (result.exitCode != 0) {
      throw AppMigrationException('桌面快捷方式创建失败：${result.stderr}');
    }
    return shortcut;
  }

  Future<File?> _resolveShortcutExecutable(
    MigratableApp app,
    String targetPath,
  ) async {
    final relativeExecutable = _relativeChildPath(
      app.executablePath,
      app.installPath,
    );
    if (relativeExecutable != null) {
      final movedExecutable = File(
        _joinWindowsPath(targetPath, relativeExecutable),
      );
      if (await movedExecutable.exists()) {
        return movedExecutable;
      }
    }
    return _findPrimaryExecutable(Directory(targetPath), app.name);
  }

  Future<File?> _findPrimaryExecutable(
    Directory directory,
    String appName,
  ) async {
    final candidates = <File>[];
    await for (final entity in directory.list(
      recursive: true,
      followLinks: false,
    )) {
      if (entity is File && entity.path.toLowerCase().endsWith('.exe')) {
        candidates.add(entity);
      }
    }
    candidates.sort(
      (a, b) =>
          _executableScore(b, appName).compareTo(_executableScore(a, appName)),
    );
    return candidates.firstOrNull;
  }

  int _executableScore(File file, String appName) {
    final fileName = file.uri.pathSegments.last.toLowerCase();
    final fullPath = file.path.toLowerCase();
    final appLower = appName.toLowerCase();
    var score = 1000 - fullPath.split(Platform.pathSeparator).length * 10;
    // Prefer launchable app binaries over uninstallers or helper processes when
    // the registry does not expose a reliable DisplayIcon executable.
    if (fileName.contains(RegExp(r'unins|uninstall|setup|update|helper'))) {
      score -= 300;
    }
    if (appLower.contains('7-zip') && fileName == '7zfm.exe') {
      score += 500;
    }
    final tokens = appLower
        .split(RegExp(r'[^a-z0-9]+'))
        .where((token) => token.length >= 2);
    for (final token in tokens) {
      if (fileName.contains(token)) score += 60;
    }
    if (!fullPath.contains(RegExp(r'\\(bin|app|program|client)\\'))) {
      score += 20;
    }
    return score;
  }

  Future<Directory> _desktopDirectory() async {
    final userProfile = Platform.environment['USERPROFILE'];
    final desktop = Directory('$userProfile\\Desktop');
    if (await desktop.exists()) return desktop;
    return Directory('${Platform.environment['PUBLIC']}\\Desktop');
  }

  Map<String, dynamic> _asMap(dynamic value) {
    if (value is Map<String, dynamic>) return value;
    if (value is Map) return value.cast<String, dynamic>();
    return const {};
  }

  List<dynamic> _asList(dynamic value) {
    if (value is List) return value;
    if (value == null) return const [];
    return [value];
  }

  int _parseInt(dynamic value) => int.tryParse('$value') ?? 0;

  String _string(dynamic value, {String fallback = ''}) {
    final text = '$value'.trim();
    return text.isEmpty || text == 'null' ? fallback : text;
  }

  String _safeFileName(String value) {
    final sanitized = value
        .replaceAll(RegExp(r'[<>:"/\\|?*\x00-\x1F]'), '_')
        .trim();
    return sanitized.isEmpty ? 'app' : sanitized;
  }

  String _joinWindowsPath(String root, String child) {
    final normalizedRoot = root.trim().replaceAll('/', '\\');
    final normalizedChild = child.trim().replaceAll('/', '\\');
    if (normalizedRoot.endsWith('\\')) {
      return '$normalizedRoot$normalizedChild';
    }
    return '$normalizedRoot\\$normalizedChild';
  }

  String? _relativeChildPath(String child, String parent) {
    if (child.trim().isEmpty || parent.trim().isEmpty) return null;
    final normalizedChild = child.replaceAll('/', '\\');
    final normalizedParent = parent
        .replaceAll('/', '\\')
        .replaceFirst(RegExp(r'\\+$'), '');
    final childLower = normalizedChild.toLowerCase();
    final parentLower = '$normalizedParent\\'.toLowerCase();
    if (!childLower.startsWith(parentLower)) return null;
    final relative = normalizedChild.substring(parentLower.length);
    return relative.isEmpty ? null : relative;
  }
}

class AppMigrationException implements Exception {
  const AppMigrationException(this.message);

  final String message;

  @override
  String toString() => message;
}

const _scanScript = r'''
$ErrorActionPreference = "SilentlyContinue"
$roots = @(
  @{ Path = "HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*"; Bits = "64 位" },
  @{ Path = "HKLM:\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*"; Bits = "32 位" },
  @{ Path = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*"; Bits = "当前用户" }
)
$processes = Get-CimInstance Win32_Process | Select-Object Name,ExecutablePath
function Normalize-InstallPath($entry) {
  $path = [string]$entry.InstallLocation
  if ([string]::IsNullOrWhiteSpace($path) -and $entry.DisplayIcon) {
    $icon = [string]$entry.DisplayIcon
    $icon = $icon.Trim('"')
    $icon = $icon -replace ',\d+$',''
    if (Test-Path $icon) { $path = Split-Path $icon -Parent }
  }
  if ([string]::IsNullOrWhiteSpace($path)) { return "" }
  $expanded = [Environment]::ExpandEnvironmentVariables($path.Trim('"'))
  if (!(Test-Path $expanded -PathType Container)) { return "" }
  return (Resolve-Path $expanded).Path.TrimEnd('\')
}
function Resolve-ExecutablePath($entry, $installPath) {
  $paths = New-Object System.Collections.Generic.List[string]
  foreach ($raw in @($entry.DisplayIcon, $entry.UninstallString)) {
    if ([string]::IsNullOrWhiteSpace($raw)) { continue }
    $expanded = [Environment]::ExpandEnvironmentVariables([string]$raw)
    $match = [regex]::Match($expanded, '([A-Za-z]:\\[^"]+?\.exe)')
    if ($match.Success) { $paths.Add($match.Groups[1].Value.Trim('"')) }
  }
  foreach ($path in $paths) {
    if ((Test-Path $path -PathType Leaf) -and
        $path.ToLowerInvariant().StartsWith($installPath.ToLowerInvariant()) -and
        !([IO.Path]::GetFileName($path).ToLowerInvariant() -match 'unins|uninstall|setup|update|helper')) {
      return (Resolve-Path $path).Path
    }
  }
  try {
    $name = ([string]$entry.DisplayName).ToLowerInvariant()
    $files = Get-ChildItem -LiteralPath $installPath -Recurse -File -Filter *.exe -Force |
      Sort-Object @{
        Expression = {
          $file = $_.Name.ToLowerInvariant()
          if ($name.Contains("7-zip") -and $file -eq "7zfm.exe") { return 0 }
          if ($file -match 'unins|uninstall|setup|update|helper') { return 8 }
          if ($name.Split(" -_.()[]{}") | Where-Object { $_.Length -ge 2 -and $file.Contains($_) }) { return 1 }
          return 3
        }
      }, @{ Expression = { $_.FullName.Split('\').Count } }, Length
    if ($files) { return $files[0].FullName }
  } catch {}
  return ""
}
function Measure-AppDir($path) {
  try {
    return [int64]((Get-ChildItem -LiteralPath $path -Recurse -File -Force |
      Measure-Object -Property Length -Sum).Sum)
  } catch {
    return 0
  }
}
function Is-CDriveUserAppPath($path) {
  if ([string]::IsNullOrWhiteSpace($path)) { return $false }
  $lowerPath = $path.ToLowerInvariant()
  if (!$lowerPath.StartsWith("c:\")) { return $false }
  $blockedRoots = @(
    "$env:WINDIR",
    "$env:ProgramData\Microsoft",
    "$env:ProgramFiles\WindowsApps",
    "$env:ProgramFiles\Common Files\Microsoft Shared",
    "${env:ProgramFiles(x86)}\Common Files\Microsoft Shared"
  )
  foreach ($root in $blockedRoots) {
    if (![string]::IsNullOrWhiteSpace($root) -and $lowerPath.StartsWith($root.ToLowerInvariant())) {
      return $false
    }
  }
  return $true
}
function Get-Compatibility($name, $publisher, $path, $uninstall) {
  $reasons = New-Object System.Collections.Generic.List[string]
  $lower = "$name $publisher $path $uninstall".ToLowerInvariant()
  $systemTokens = @(
    "microsoft windows",
    "windows driver",
    "driver package",
    "defender",
    "security update",
    "runtime",
    "redistributable",
    "appx",
    "msix",
    "system32",
    "windowsapps",
    "visual c++"
  )
  foreach ($token in $systemTokens) {
    if ($lower.Contains($token)) {
      $reasons.Add("系统组件、运行库、驱动或商店应用默认不支持迁移")
      return @{ Level = "unsupported"; Reasons = @($reasons) }
    }
  }
  if ($lower.Contains("update") -or $lower.Contains("service") -or $lower.Contains("helper")) {
    $reasons.Add("存在更新器、服务或辅助进程，迁移前需谨慎验证")
    return @{ Level = "caution"; Reasons = @($reasons) }
  }
  $reasons.Add("非系统应用位于 C 盘，可生成迁移计划")
  return @{ Level = "movable"; Reasons = @($reasons) }
}
$apps = foreach ($root in $roots) {
  Get-ItemProperty $root.Path | ForEach-Object {
    if ([string]::IsNullOrWhiteSpace($_.DisplayName) -or $_.SystemComponent -eq 1) { return }
    $path = Normalize-InstallPath $_
    if ([string]::IsNullOrWhiteSpace($path)) { return }
    if (!(Is-CDriveUserAppPath $path)) { return }
    $compat = Get-Compatibility $_.DisplayName $_.Publisher $path $_.UninstallString
    if ($compat.Level -eq "unsupported") { return }
    $running = @($processes | Where-Object {
      $_.ExecutablePath -and $_.ExecutablePath.ToLowerInvariant().StartsWith($path.ToLowerInvariant())
    }).Count -gt 0
    [pscustomobject]@{
      id = [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes("$($_.DisplayName)|$path"))
      name = [string]$_.DisplayName
      version = [string]$_.DisplayVersion
      publisher = [string]$_.Publisher
      bitness = [string]$root.Bits
      installPath = $path
      executablePath = Resolve-ExecutablePath $_ $path
      sizeBytes = Measure-AppDir $path
      running = $running
      compatibility = $compat.Level
      reasons = @($compat.Reasons)
    }
  }
}
[pscustomobject]@{ apps = @($apps) } | ConvertTo-Json -Depth 5 -Compress
''';

const _volumeScript = r'''
$volumes = Get-CimInstance Win32_LogicalDisk -Filter "DriveType=3" |
  Select-Object DeviceID,FileSystem,Size,FreeSpace
[pscustomobject]@{
  volumes = @($volumes | ForEach-Object {
    [pscustomobject]@{
      drive = [string]$_.DeviceID
      fileSystem = [string]$_.FileSystem
      totalBytes = [int64]$_.Size
      freeBytes = [int64]$_.FreeSpace
    }
  })
} | ConvertTo-Json -Depth 4 -Compress
''';
