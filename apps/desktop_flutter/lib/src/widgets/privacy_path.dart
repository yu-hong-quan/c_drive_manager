import 'package:flutter/material.dart';

import '../features/settings/settings_service.dart';

/// 依照已保存的隐私偏好显示目录，文件操作仍使用原始路径。
class PrivacyPath extends StatelessWidget {
  const PrivacyPath(this.path, {super.key, this.style});

  final String path;
  final TextStyle? style;

  @override
  Widget build(BuildContext context) {
    return ValueListenableBuilder<bool>(
      valueListenable: SettingsService.hidePaths,
      builder: (context, hidden, child) => Text(
        hidden ? '目录已隐藏' : path,
        maxLines: 1,
        overflow: TextOverflow.ellipsis,
        style: style,
      ),
    );
  }
}
