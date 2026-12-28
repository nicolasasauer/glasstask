import 'package:material_ui/material_ui.dart';

import '../../l10n/generated/app_localizations.dart';
import '../model/notes.dart';
import 'design.dart';

/// What the user decided in the note dialog.
sealed class NoteChoice {
  const NoteChoice();
}

/// Keep the note with this text (empty: a bare mark).
class NoteSaved extends NoteChoice {
  const NoteSaved(this.text);
  final String text;
}

class NoteDeleted extends NoteChoice {
  const NoteDeleted();
}

/// Asks for a note's text. [time] says which moment it is for; [text] is
/// what it says now, or `null` for a new note. `null` if cancelled.
Future<NoteChoice?> showNoteDialog(
  BuildContext context, {
  required String time,
  String? text,
}) => showDialog<NoteChoice>(
  context: context,
  builder: (context) => _NoteDialog(time: time, text: text),
);

class _NoteDialog extends StatefulWidget {
  const _NoteDialog({required this.time, this.text});

  final String time;
  final String? text;

  @override
  State<_NoteDialog> createState() => _NoteDialogState();
}

class _NoteDialogState extends State<_NoteDialog> {
  late final _text = TextEditingController(text: widget.text);

  @override
  void dispose() {
    _text.dispose();
    super.dispose();
  }

  void _save() => Navigator.pop(context, NoteSaved(_text.text));

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    final theme = Theme.of(context);
    final isNew = widget.text == null;
    return AlertDialog(
      title: Text(isNew ? l10n.noteAddTitle : l10n.noteEditTitle),
      scrollable: true,
      content: SizedBox(
        width: 400,
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          mainAxisSize: MainAxisSize.min,
          children: [
            // The moment is fixed when the dialog opens, however long the
            // typing takes.
            Text(
              l10n.noteTime(widget.time),
              key: const Key('note-time'),
              style: theme.textTheme.bodyMedium?.copyWith(
                color: theme.colorScheme.onSurfaceVariant,
              ),
            ),
            const SizedBox(height: Space.md),
            TextField(
              key: const Key('note-text'),
              controller: _text,
              autofocus: true,
              maxLength: Notes.maxLength,
              // The count only matters near the end.
              buildCounter:
                  (
                    context, {
                    required currentLength,
                    required isFocused,
                    required maxLength,
                  }) => currentLength < Notes.maxLength - 50
                  ? const SizedBox.shrink()
                  : Text('$currentLength/$maxLength'),
              textInputAction: TextInputAction.done,
              decoration: InputDecoration(
                labelText: l10n.noteTextLabel,
                hintText: l10n.noteTextExample,
              ),
              onSubmitted: (_) => _save(),
            ),
          ],
        ),
      ),
      actions: [
        if (!isNew)
          TextButton(
            key: const Key('note-delete'),
            onPressed: () => Navigator.pop(context, const NoteDeleted()),
            child: Text(l10n.noteDelete),
          ),
        TextButton(
          onPressed: () => Navigator.pop(context),
          child: Text(l10n.cancel),
        ),
        FilledButton(
          key: const Key('note-save'),
          onPressed: _save,
          child: Text(l10n.noteSave),
        ),
      ],
    );
  }
}
