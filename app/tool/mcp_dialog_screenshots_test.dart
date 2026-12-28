// Renders the MCP dialog for review: its groups of commands, closed and with
// the writing one open, in English and German, light and dark, wide and
// narrow.
//
//   cd app && flutter test tool/mcp_dialog_screenshots_test.dart --update-goldens
//
// The pictures land in app/build/design-review/<tag>/mcp-dialog/ (tag as in
// design_review_test.dart).

import 'dart:io';

import 'package:a_better_taskmanager/l10n/generated/app_localizations.dart';
import 'package:a_better_taskmanager/src/model/mcp.dart';
import 'package:a_better_taskmanager/src/ui/app_theme.dart';
import 'package:a_better_taskmanager/src/ui/mcp_dialog.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'demo.dart';

final _tag = Platform.environment['DESIGN_REVIEW_TAG'] ?? 'current';

const _tools = [
  'system_overview',
  'list_processes',
  'process_details',
  'network_connections',
  'history',
  'processes_at',
  'frame_rates',
  'events',
  'file_users',
  'startup_programs',
  'services',
  'storage_overview',
  'storage_folders',
  'storage_changes',
  'measurement_start',
  'measurement_stop',
  'measurement_result',
];

class _Mcp implements McpSource {
  _Mcp(this.access);

  final McpAccessLevel access;

  @override
  McpSettingsInfo load() => McpSettingsInfo(
    access: access,
    disabled: const [],
    tools: _tools,
    writeTools: const ['measurement_export', 'add_note'],
    serverPath: 'tm-mcp.exe',
  );

  @override
  Future<void> save({
    required McpAccessLevel access,
    required List<String> disabled,
  }) async {}
}

void main() {
  for (final (lang, brightness, width) in [
    ('en', Brightness.light, 1000.0),
    ('de', Brightness.dark, 1000.0),
    ('de', Brightness.light, 400.0),
  ]) {
    for (final access in [McpAccessLevel.read, McpAccessLevel.readWrite]) {
      final name = '${access.name}-$lang-${brightness.name}-${width.toInt()}';
      testWidgets(name, (tester) async {
        await tester.runAsync(loadFonts);
        tester.view.physicalSize = Size(width, 900) * 2;
        tester.view.devicePixelRatio = 2;
        addTearDown(tester.view.reset);
        await tester.pumpWidget(
          MaterialApp(
            locale: Locale(lang),
            localizationsDelegates: AppLocalizations.localizationsDelegates,
            supportedLocales: AppLocalizations.supportedLocales,
            debugShowCheckedModeBanner: false,
            theme: appTheme(brightness),
            home: Scaffold(body: McpDialog(source: _Mcp(access))),
          ),
        );
        await tester.pumpAndSettle();
        if (access == McpAccessLevel.readWrite) {
          final group = find.byKey(const Key('mcp-group-write-state'));
          await tester.ensureVisible(group);
          await tester.pumpAndSettle();
          await tester.tap(group);
          await tester.pumpAndSettle();
        }
        await expectLater(
          find.byType(McpDialog),
          matchesGoldenFile(
            '../build/design-review/$_tag/mcp-dialog/$name.png',
          ),
        );
      });
    }
  }
}
