import 'package:flutter/material.dart';

/// 在窗口可见区域显示任务进度，长列表滚动不会把进度或取消入口推到屏幕外。
class TaskProgressOverlay extends StatefulWidget {
  const TaskProgressOverlay({
    super.key,
    required this.title,
    required this.subtitle,
    required this.icon,
    this.progress,
    this.onCancel,
    this.cancelling = false,
  });

  final String title;
  final String subtitle;
  final double? progress;
  final IconData icon;
  final VoidCallback? onCancel;
  final bool cancelling;

  @override
  State<TaskProgressOverlay> createState() => _TaskProgressOverlayState();
}

class _TaskProgressOverlayState extends State<TaskProgressOverlay> {
  final _portal = OverlayPortalController()..show();

  @override
  Widget build(BuildContext context) {
    final reduceMotion = MediaQuery.disableAnimationsOf(context);
    final theme = Theme.of(context);
    return OverlayPortal(
      controller: _portal,
      overlayChildBuilder: (context) => Positioned(
        top: 76,
        left: 0,
        right: 0,
        bottom: 0,
        child: Stack(
          fit: StackFit.expand,
          children: [
            const ModalBarrier(color: Color(0x50000000), dismissible: false),
            Center(
              child: TweenAnimationBuilder<double>(
                duration: reduceMotion
                    ? Duration.zero
                    : const Duration(milliseconds: 160),
                tween: Tween(begin: 0, end: 1),
                builder: (context, opacity, child) =>
                    Opacity(opacity: opacity, child: child),
                child: Card(
                  color: theme.cardColor,
                  elevation: 12,
                  margin: const EdgeInsets.all(20),
                  child: SizedBox(
                    width: 400,
                    child: Padding(
                      padding: const EdgeInsets.all(26),
                      child: FocusScope(
                        autofocus: true,
                        child: Column(
                          mainAxisSize: MainAxisSize.min,
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: [
                            Icon(
                              widget.icon,
                              color: theme.colorScheme.primary,
                              size: 30,
                            ),
                            const SizedBox(height: 14),
                            Semantics(
                              liveRegion: true,
                              child: Text(
                                widget.title,
                                style: theme.textTheme.titleLarge,
                              ),
                            ),
                            const SizedBox(height: 8),
                            Text(widget.subtitle),
                            if (!reduceMotion || widget.progress != null) ...[
                              const SizedBox(height: 18),
                              ClipRRect(
                                borderRadius: BorderRadius.circular(6),
                                child: LinearProgressIndicator(
                                  value: widget.progress,
                                  minHeight: 6,
                                ),
                              ),
                            ],
                            if (widget.onCancel != null) ...[
                              const SizedBox(height: 14),
                              Align(
                                alignment: Alignment.centerRight,
                                child: TextButton(
                                  onPressed: widget.cancelling
                                      ? null
                                      : widget.onCancel,
                                  child: Text(
                                    widget.cancelling ? '正在停止…' : '取消任务',
                                  ),
                                ),
                              ),
                            ],
                          ],
                        ),
                      ),
                    ),
                  ),
                ),
              ),
            ),
          ],
        ),
      ),
      child: const SizedBox.shrink(),
    );
  }
}
