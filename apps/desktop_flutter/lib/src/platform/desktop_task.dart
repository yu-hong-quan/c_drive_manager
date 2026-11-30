import 'package:flutter/foundation.dart';

/// 同一窗口只运行一个会改变磁盘状态的任务或扫描，避免切页后丢失任务反馈。
class DesktopTask {
  static final _busy = ValueNotifier(false);

  static ValueListenable<bool> get busy => _busy;

  /// 状态跨异步步骤保留，在失败或取消后同样释放导航和退出限制。
  static Future<void> run(Future<void> Function() action) async {
    if (_busy.value) return;
    _busy.value = true;
    try {
      await action();
    } finally {
      _busy.value = false;
    }
  }
}
