<script setup lang="ts">
import { onMounted, onBeforeUnmount, ref, watch } from 'vue';
import { EditorState, StateEffect, StateField } from '@codemirror/state';
import {
  Decoration,
  type DecorationSet,
  EditorView,
  drawSelection,
  highlightActiveLine,
  highlightActiveLineGutter,
  keymap,
  lineNumbers,
} from '@codemirror/view';
import { bracketMatching, foldGutter, StreamLanguage } from '@codemirror/language';
import { lua } from '@codemirror/legacy-modes/mode/lua';
import { oneDark } from '@codemirror/theme-one-dark';
import { defaultKeymap, history, historyKeymap, indentWithTab } from '@codemirror/commands';

const props = defineProps<{
  modelValue: string;
  fileKind: string;
  errorLine: number | null;
}>();

const emit = defineEmits<{
  'update:modelValue': [value: string];
  save: [];
}>();

const hostRef = ref<HTMLElement | null>(null);
let view: EditorView | null = null;
let suppressingUpdate = false;

const setErrorLineEffect = StateEffect.define<number | null>();

const errorLineField = StateField.define<DecorationSet>({
  create() {
    return Decoration.none;
  },
  update(decos, tr) {
    for (const eff of tr.effects) {
      if (eff.is(setErrorLineEffect)) {
        const lineNum = eff.value;
        if (!lineNum || lineNum < 1 || lineNum > tr.state.doc.lines) {
          return Decoration.none;
        }
        const line = tr.state.doc.line(lineNum);
        return Decoration.set([Decoration.line({ class: 'cm-error-line' }).range(line.from)]);
      }
    }
    return decos.map(tr.changes);
  },
  provide: (f) => EditorView.decorations.from(f),
});

function buildExtensions() {
  const exts = [
    lineNumbers(),
    highlightActiveLineGutter(),
    foldGutter(),
    drawSelection(),
    history(),
    bracketMatching(),
    highlightActiveLine(),
    oneDark,
    errorLineField,
    keymap.of([
      indentWithTab,
      ...defaultKeymap,
      ...historyKeymap,
      {
        key: 'Mod-s',
        run: () => {
          emit('save');
          return true;
        },
      },
    ]),
    EditorView.updateListener.of((u) => {
      if (u.docChanged && !suppressingUpdate) {
        emit('update:modelValue', u.state.doc.toString());
      }
    }),
  ];
  if (props.fileKind === 'luau' || props.fileKind === 'lua') {
    exts.push(StreamLanguage.define(lua));
  }
  return exts;
}

function applyErrorLine(line: number | null) {
  if (!view) return;
  view.dispatch({ effects: setErrorLineEffect.of(line) });
}

function jumpToLine(line: number) {
  if (!view) return;
  const clamped = Math.max(1, Math.min(line, view.state.doc.lines));
  const pos = view.state.doc.line(clamped).from;
  view.dispatch({
    selection: { anchor: pos },
    effects: EditorView.scrollIntoView(pos, { y: 'center' }),
  });
  view.focus();
}

defineExpose({ jumpToLine });

onMounted(() => {
  if (!hostRef.value) return;
  const state = EditorState.create({
    doc: props.modelValue,
    extensions: buildExtensions(),
  });
  view = new EditorView({
    state,
    parent: hostRef.value,
  });
  applyErrorLine(props.errorLine);
});

watch(
  () => props.modelValue,
  (val) => {
    if (!view) return;
    if (view.state.doc.toString() === val) return;
    suppressingUpdate = true;
    view.dispatch({
      changes: { from: 0, to: view.state.doc.length, insert: val },
    });
    suppressingUpdate = false;
    applyErrorLine(props.errorLine);
  },
);

watch(
  () => props.errorLine,
  (line) => applyErrorLine(line),
);

onBeforeUnmount(() => {
  view?.destroy();
  view = null;
});
</script>

<template>
  <div ref="hostRef" class="editor-host"></div>
</template>
