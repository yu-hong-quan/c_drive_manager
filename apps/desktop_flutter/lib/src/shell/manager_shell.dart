import 'package:flutter/material.dart';

import '../features/about/about_author_page.dart';
import '../features/app_migration/app_migration_page.dart';
import '../features/cleanup/cleanup_page.dart';
import '../features/quarantine/quarantine_page.dart';
import '../features/settings/settings_page.dart';
import '../features/settings/settings_service.dart';
import '../features/system_info/system_info_page.dart';
import '../features/wechat/wechat_page.dart';
import '../platform/desktop_task.dart';
import '../platform/window_controller.dart';
import '../theme/app_colors.dart';
import '../widgets/animated_app_dialog.dart';
import 'top_navigation.dart';

/// 桌面窗口负责保留各页的工作状态，并协调有进行中任务时的导航和退出。
class ManagerShell extends StatefulWidget {
  const ManagerShell({super.key});

  @override
  State<ManagerShell> createState() => _ManagerShellState();
}

class _ManagerShellState extends State<ManagerShell>
    with SingleTickerProviderStateMixin {
  int _selectedIndex = 0;
  final _visited = <int>{0};
  final _scrollControllers = List.generate(7, (_) => ScrollController());
  late final _fade = AnimationController(
    vsync: this,
    duration: const Duration(milliseconds: 160),
    value: 1,
  );
  bool _showingBusyDialog = false;
  final _settingsService = SettingsService();

  @override
  void initState() {
    super.initState();
    WindowController.setCloseHandler(_requestClose);
  }

  @override
  void dispose() {
    WindowController.setCloseHandler(null);
    for (final controller in _scrollControllers) {
      controller.dispose();
    }
    _fade.dispose();
    super.dispose();
  }

  void _selectPage(int index) {
    if (index == _selectedIndex || DesktopTask.busy.value) return;
    setState(() {
      // 磁盘记录可能由其他页更新，重新进入隔离区时从磁盘读取。
      if (_selectedIndex == 4) _visited.remove(4);
      _selectedIndex = index;
      _visited.add(index);
    });
    if (!MediaQuery.disableAnimationsOf(context)) _fade.forward(from: 0.72);
  }

  Future<void> _requestClose([bool exit = false]) async {
    final settings = await _settingsService.load();
    if (!mounted) return;
    if (!DesktopTask.busy.value) {
      if (!exit && settings.minimizeToTray) {
        await WindowController.hideToTray();
      } else {
        await WindowController.close();
      }
      return;
    }
    if (_showingBusyDialog) return;
    _showingBusyDialog = true;
    try {
      await showAnimatedAppDialog<void>(
        context: context,
        builder: (context) => AlertDialog(
          title: const Text('任务正在进行'),
          content: const Text('请等待当前任务结束，或使用任务界面提供的取消入口。'),
          actions: [
            TextButton(
              onPressed: () => Navigator.of(context).pop(),
              child: const Text('返回任务'),
            ),
          ],
        ),
      );
    } finally {
      _showingBusyDialog = false;
    }
  }

  Widget _buildPage(int index) {
    final controller = _scrollControllers[index];
    return Scrollbar(
      controller: controller,
      thumbVisibility: true,
      child: SingleChildScrollView(
        controller: controller,
        padding: const EdgeInsets.fromLTRB(40, 34, 40, 36),
        child: switch (index) {
          0 => const CleanupPage(),
          1 => const AppMigrationPage(),
          2 => const WechatPage(),
          3 => const SystemInfoPage(),
          4 => const QuarantinePage(),
          5 => const SettingsPage(),
          _ => const AboutAuthorPage(),
        },
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final dark = Theme.of(context).brightness == Brightness.dark;

    return Scaffold(
      backgroundColor: Theme.of(context).scaffoldBackgroundColor,
      body: DecoratedBox(
        decoration: BoxDecoration(
          border: Border.all(
            color: dark ? const Color(0xFF303A3F) : AppColors.windowBorder,
          ),
        ),
        child: SafeArea(
          child: Column(
            children: [
              TopNavigation(
                selectedIndex: _selectedIndex,
                onSelected: _selectPage,
                onClose: _requestClose,
              ),
              Expanded(
                child: FadeTransition(
                  opacity: _fade,
                  child: IndexedStack(
                    index: _selectedIndex,
                    sizing: StackFit.expand,
                    children: [
                      for (
                        var index = 0;
                        index < _scrollControllers.length;
                        index++
                      )
                        ExcludeFocus(
                          excluding: index != _selectedIndex,
                          child: TickerMode(
                            enabled: index == _selectedIndex,
                            child: _visited.contains(index)
                                ? _buildPage(index)
                                : const SizedBox.shrink(),
                          ),
                        ),
                    ],
                  ),
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}
