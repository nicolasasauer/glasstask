import 'package:material_ui/material_ui.dart';

import '../../l10n/generated/app_localizations.dart';
import '../rust/api/monitor.dart';
import '../util/format.dart';
import 'app_theme.dart';
import 'design.dart';
import 'process_icon.dart';

/// How fluently each game (or other app that draws steadily) runs: its
/// frame rate now, and the average, 1 % low and longest frame of the last
/// minute. Says so where Windows doesn't share it, with the way to why.
class FramesCard extends StatelessWidget {
  const FramesCard({
    super.key,
    required this.programs,
    required this.exePathOf,
    this.onOpenCapabilities,
  });

  /// `null` where frame rates can't be measured.
  final List<ProgramFrames>? programs;

  /// The program file of a process, for its icon.
  final String? Function(int pid) exePathOf;
  final VoidCallback? onOpenCapabilities;

  /// Narrower than this, an app's name gets a line of its own.
  static const _wide = 560.0;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    final locale = Localizations.localeOf(context).toLanguageTag();
    final text = Theme.of(context).textTheme;
    final muted = text.bodySmall?.copyWith(color: AppTokens.of(context).muted);
    final programs = this.programs;

    Widget note(String message) => Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Icon(Icons.info_outline, size: 16, color: muted?.color),
        const SizedBox(width: Space.iconGap),
        Expanded(child: Text(message, style: muted)),
      ],
    );

    Widget heading(String label, String hint) => Expanded(
      child: Tooltip(
        message: hint,
        constraints: const BoxConstraints(maxWidth: 320),
        child: Text(label, style: muted, textAlign: TextAlign.end),
      ),
    );
    final headings = [
      heading(l10n.framesNow, ''),
      heading(l10n.framesAverage, l10n.framesSpanHint),
      heading(l10n.framesLow, l10n.framesLowHint),
      heading(l10n.framesLongest, l10n.framesSpanHint),
    ];

    List<Widget> values(ProgramFrames p) => [
      for (final value in [
        l10n.framesFps(formatFps(p.fps, locale)),
        l10n.framesFps(formatFps(p.averageFps, locale)),
        l10n.framesFps(formatFps(p.low1PercentFps, locale)),
        l10n.framesMs(formatFrameMs(p.spanLongestMs, locale)),
      ])
        Expanded(
          child: Text(
            value,
            style: numberStyle(text.bodyMedium),
            textAlign: TextAlign.end,
          ),
        ),
    ];

    Widget name(ProgramFrames p) => Row(
      children: [
        ProcessIcon(name: p.name, exePath: exePathOf(p.pid)),
        const SizedBox(width: Space.sm),
        Expanded(
          child: Text(
            p.name,
            style: text.bodyMedium,
            overflow: TextOverflow.ellipsis,
          ),
        ),
      ],
    );

    return Card(
      key: const Key('frames'),
      child: Padding(
        padding: const EdgeInsets.all(Space.md),
        child: LayoutBuilder(
          builder: (context, box) {
            final wide = box.maxWidth >= _wide;
            return Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Wrap(
                  spacing: Space.md,
                  crossAxisAlignment: WrapCrossAlignment.end,
                  children: [
                    Text(l10n.framesTitle, style: text.titleSmall),
                    if (programs?.isNotEmpty ?? false)
                      Text(l10n.framesSpan, style: muted),
                  ],
                ),
                const SizedBox(height: Space.sm),
                if (programs == null) ...[
                  note(l10n.framesUnavailable),
                  if (onOpenCapabilities != null)
                    Padding(
                      padding: const EdgeInsetsDirectional.only(start: 16),
                      child: TextButton.icon(
                        key: const Key('frames-capabilities'),
                        onPressed: onOpenCapabilities,
                        style: TextButton.styleFrom(
                          visualDensity: VisualDensity.compact,
                          tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                        ),
                        icon: const Icon(Icons.arrow_forward, size: 16),
                        label: Text(l10n.sensorsWhyLink(l10n.capTitle)),
                      ),
                    ),
                ] else if (programs.isEmpty)
                  note(l10n.framesNone)
                else ...[
                  Row(
                    crossAxisAlignment: CrossAxisAlignment.end,
                    children: [
                      if (wide) const Expanded(flex: 2, child: SizedBox()),
                      ...headings,
                    ],
                  ),
                  for (final p in programs) ...[
                    const SizedBox(height: Space.sm),
                    if (wide)
                      Row(
                        children: [
                          Expanded(flex: 2, child: name(p)),
                          ...values(p),
                        ],
                      )
                    else ...[
                      name(p),
                      const SizedBox(height: Space.xxs),
                      Row(children: values(p)),
                    ],
                  ],
                ],
              ],
            );
          },
        ),
      ),
    );
  }
}
