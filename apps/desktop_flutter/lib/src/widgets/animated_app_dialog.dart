import 'package:flutter/material.dart';

/// 统一弹窗进退场，并保留模态弹窗的键盘焦点管理。
Future<T?> showAnimatedAppDialog<T>({
  required BuildContext context,
  required WidgetBuilder builder,
  bool barrierDismissible = true,
}) {
  final reduceMotion = MediaQuery.disableAnimationsOf(context);
  return Navigator.of(context, rootNavigator: true).push<T>(
    RawDialogRoute<T>(
      barrierDismissible: barrierDismissible,
      barrierLabel: MaterialLocalizations.of(context).modalBarrierDismissLabel,
      barrierColor: Colors.black.withAlpha(72),
      transitionDuration: reduceMotion
          ? Duration.zero
          : const Duration(milliseconds: 180),
      traversalEdgeBehavior: TraversalEdgeBehavior.closedLoop,
      pageBuilder: (routeContext, animation, secondaryAnimation) {
        return SafeArea(child: Builder(builder: builder));
      },
      transitionBuilder: (context, animation, secondaryAnimation, child) {
        if (reduceMotion) return child;
        final curved = animation.drive(CurveTween(curve: Curves.easeOutCubic));
        return FadeTransition(
          opacity: animation.drive(CurveTween(curve: Curves.easeOutCubic)),
          child: ScaleTransition(
            scale: Tween<double>(begin: 0.97, end: 1).animate(curved),
            child: child,
          ),
        );
      },
    ),
  );
}
