import 'package:flutter/services.dart';

/// Thin Dart bridge for native Windows caption actions used by the custom top bar.
class WindowController {
  static const _channel = MethodChannel('c_drive_manager/window');

  static Future<void> startDrag() => _channel.invokeMethod<void>('startDrag');

  static Future<void> minimize() => _channel.invokeMethod<void>('minimize');

  static Future<void> toggleMaximize() =>
      _channel.invokeMethod<void>('toggleMaximize');

  static Future<void> close() => _channel.invokeMethod<void>('close');

  /// 隐藏窗口，托盘图标仍可用于打开或退出应用。
  static Future<void> hideToTray() => _channel.invokeMethod<void>('hideToTray');

  /// 接收来自托盘和系统快捷键的关闭请求，并由窗口页面判断任务是否允许退出。
  static void setCloseHandler(Future<void> Function(bool exit)? handleClose) {
    _channel.setMethodCallHandler(
      handleClose == null
          ? null
          : (call) async {
              if (call.method == 'requestClose' ||
                  call.method == 'requestExit') {
                await handleClose(call.method == 'requestExit');
              }
            },
    );
  }
}
