import { autocompletion, closeCompletion, completeFromList, completionKeymap } from '@codemirror/autocomplete';
import { defaultKeymap, history, historyKeymap } from '@codemirror/commands';
import { StandardSQL, sql } from '@codemirror/lang-sql';
import { HighlightStyle, bracketMatching, syntaxHighlighting } from '@codemirror/language';
import { Compartment, EditorState, StateEffect, StateField } from '@codemirror/state';
import { Decoration, EditorView, keymap } from '@codemirror/view';
import { tags } from '@lezer/highlight';
import { useEffect, useRef } from 'react';
import { type State, session } from '../session';

const setMark = StateEffect.define<{ from: number; to: number } | null>();

/** Underlines the place the engine complains about. */
const mark = StateField.define({
  create: () => Decoration.none,
  update(marks, transaction) {
    let next = marks.map(transaction.changes);
    for (const effect of transaction.effects) {
      if (!effect.is(setMark)) continue;
      next = effect.value ? Decoration.set([Decoration.mark({ class: 'cm-wrong' }).range(effect.value.from, effect.value.to)]) : Decoration.none;
    }
    return next;
  },
  provide: (field) => EditorView.decorations.from(field),
});

const highlight = HighlightStyle.define([
  { tag: tags.keyword, color: '#0f5c86', fontWeight: '500' },
  { tag: [tags.string, tags.number, tags.bool, tags.null], color: '#0d6b62' },
  { tag: tags.comment, color: '#5a7488', fontStyle: 'italic' },
]);

const language = new Compartment();

export function Editor({ state }: { state: State }) {
  const host = useRef<HTMLDivElement>(null);
  const view = useRef<EditorView>(null);
  const { error, schema } = state;

  useEffect(() => {
    if (!host.current) return;
    const submit = (editor: EditorView) => {
      closeCompletion(editor);
      void session.submit();
      return true;
    };
    const editor = new EditorView({
      parent: host.current,
      state: EditorState.create({
        doc: session.state.sql,
        extensions: [
          history(),
          bracketMatching(),
          autocompletion({ icons: false }),
          keymap.of([{ key: 'Mod-Enter', run: submit }, ...completionKeymap, ...defaultKeymap, ...historyKeymap]),
          language.of(sql({ dialect: StandardSQL })),
          syntaxHighlighting(highlight),
          mark,
          EditorView.lineWrapping,
          EditorView.contentAttributes.of({ 'aria-label': 'SQL', autocapitalize: 'off', autocorrect: 'off', spellcheck: 'false' }),
          EditorView.updateListener.of((update) => {
            if (update.docChanged && update.state.doc.toString() !== session.state.sql) session.edit(update.state.doc.toString());
          }),
        ],
      }),
    });
    view.current = editor;
    return () => editor.destroy();
  }, []);

  // A scenario replaces the text from outside.
  useEffect(() => {
    const editor = view.current;
    if (!editor || editor.state.doc.toString() === state.sql) return;
    editor.dispatch({ changes: { from: 0, to: editor.state.doc.length, insert: state.sql } });
  }, [state.sql]);

  useEffect(() => {
    const names = Object.fromEntries([...schema.tables, ...schema.views].map((r) => [r.name, r.columns.map((c) => c.name)]));
    view.current?.dispatch({ effects: language.reconfigure([
        sql({ dialect: StandardSQL, schema: names, upperCaseKeywords: true }),
        // The library offers columns only after "table."; most queries here name them directly.
        StandardSQL.language.data.of({ autocomplete: completeFromList([...new Set(Object.values(names).flat())]) }),
      ]) });
  }, [schema.tables, schema.views]);

  useEffect(() => {
    const editor = view.current;
    if (!editor) return;
    const length = editor.state.doc.length;
    if (error?.start === undefined || error.end === undefined) {
      editor.dispatch({ effects: setMark.of(null) });
      return;
    }
    // An error at the end of the text has no characters; underline the last one instead.
    const to = Math.min(length, Math.max(error.end, error.start + 1));
    const from = Math.max(0, Math.min(error.start, to - 1));
    editor.dispatch({ effects: setMark.of(from < to ? { from, to } : null) });
  }, [error]);

  const suggestion = error?.hint?.match(/^Meinst du „(.+)“\?$/)?.[1] ?? error?.hint?.match(/^Meinst du (\S+) statt/)?.[1];
  const dirty = state.sql.trim() !== '' && state.sql.trim().replace(/;$/, '') !== state.applied.replace(/^CREATE VIEW abfrage AS /, '');
  const line = error?.start === undefined ? null : state.sql.slice(0, error.start).split('\n').length;

  const repair = () => {
    if (error?.start === undefined || error.end === undefined || !suggestion) return;
    view.current?.dispatch({ changes: { from: error.start, to: error.end, insert: suggestion } });
    view.current?.focus();
  };

  return (
    <div className="editor" data-error={error ? true : undefined}>
      <div className="editor-text" ref={host} />
      <div className="editor-foot">
        {error ? (
          <div className="problem" role="status" data-testid="problem">
            <p>
              {line !== null && <span className="line">Zeile {line}</span>}
              {error.message}
            </p>
            {suggestion ? (
              <button type="button" className="repair" onClick={repair}>
                Zu „{suggestion}“ ändern
              </button>
            ) : (
              error.hint && <p className="hint">{error.hint}</p>
            )}
          </div>
        ) : (
          !dirty ? (
            <p className="live">{state.view ? 'Läuft gerade. Schreib ruhig dein eigenes SQL rein.' : 'Hier ist noch keine Abfrage.'}</p>
          ) : (
          <button type="button" className="button strong" disabled={ state.phase !== 'ready' || state.busy !== null} onClick={() => void session.submit()}>
            SQL ausführen
            <kbd>{navigator.platform.startsWith('Mac') ? '⌘' : 'Strg'} ↵</kbd>
          </button>
          )
        )}
      </div>
    </div>
  );
}
