import { DestroyRef, Component, ElementRef, ViewEncapsulation, afterNextRender, effect, inject, model, signal, viewChild } from '@angular/core';
import { MatButtonModule } from '@angular/material/button';
import { baseKeymap, chainCommands, setBlockType, toggleMark, wrapIn } from 'prosemirror-commands';
import { history, redo, undo } from 'prosemirror-history';
import { keymap } from 'prosemirror-keymap';
import { DOMSerializer, DOMParser as ProseMirrorDOMParser, type MarkType, type Node as ProseMirrorNode, Schema } from 'prosemirror-model';
import { liftListItem, sinkListItem, splitListItem, wrapInList } from 'prosemirror-schema-list';
import { EditorState, type Command, type Transaction } from 'prosemirror-state';
import { EditorView } from 'prosemirror-view';
import { addColumnAfter, addRowAfter, deleteTable, goToNextCell, tableEditing, tableNodes } from 'prosemirror-tables';

/** Allowed marks mirror the shared rich-text allow-list (`rich_text.rs` §3.5). */
const LINK_MARK = 'link';

const schema = new Schema({
  nodes: {
    doc: { content: 'block+' },
    paragraph: {
      content: 'inline*',
      group: 'block',
      parseDOM: [{ tag: 'p' }],
      toDOM: () => ['p', 0],
    },
    heading: {
      attrs: { level: { default: 2 } },
      content: 'inline*',
      group: 'block',
      defining: true,
      parseDOM: [
        { tag: 'h2', attrs: { level: 2 } },
        { tag: 'h3', attrs: { level: 3 } },
        { tag: 'h4', attrs: { level: 4 } },
      ],
      toDOM: (node) => [`h${node.attrs['level']}`, 0],
    },
    blockquote: {
      content: 'block+',
      group: 'block',
      defining: true,
      parseDOM: [{ tag: 'blockquote' }],
      toDOM: () => ['blockquote', 0],
    },
    bullet_list: {
      content: 'list_item+',
      group: 'block',
      parseDOM: [{ tag: 'ul' }],
      toDOM: () => ['ul', 0],
    },
    ordered_list: {
      attrs: { order: { default: 1 } },
      content: 'list_item+',
      group: 'block',
      parseDOM: [{
        tag: 'ol',
        getAttrs: (dom) => {
          const raw = Number((dom as HTMLElement).getAttribute('start'));
          return { order: Number.isInteger(raw) && raw >= 1 && raw <= 999_999 ? raw : 1 };
        },
      }],
      toDOM: (node) => {
        const order = Number(node.attrs['order']) || 1;
        return order === 1 ? ['ol', 0] : ['ol', { start: order }, 0];
      },
    },
    list_item: {
      content: 'paragraph block*',
      defining: true,
      parseDOM: [{ tag: 'li' }],
      toDOM: () => ['li', 0],
    },
    text: { group: 'inline' },
    hard_break: {
      inline: true,
      group: 'inline',
      selectable: false,
      parseDOM: [{ tag: 'br' }],
      toDOM: () => ['br'],
    },
    ...tableNodes({
      tableGroup: 'block',
      cellContent: 'block+',
      cellAttributes: {},
    }),
  },
  marks: {
    strong: {
      parseDOM: [{ tag: 'strong' }, { tag: 'b' }],
      toDOM: () => ['strong', 0],
    },
    em: {
      parseDOM: [{ tag: 'em' }, { tag: 'i' }],
      toDOM: () => ['em', 0],
    },
    underline: {
      parseDOM: [{ tag: 'u' }],
      toDOM: () => ['u', 0],
    },
    link: {
      attrs: { href: {}, title: { default: null } },
      inclusive: false,
      parseDOM: [
        {
          tag: 'a[href]',
          getAttrs: (dom) => ({
            href: (dom as HTMLElement).getAttribute('href') ?? '',
            title: (dom as HTMLElement).getAttribute('title'),
          }),
        },
      ],
      toDOM: (mark) => ['a', { href: mark.attrs['href'], title: mark.attrs['title'], rel: 'noopener' }, 0],
    },
  },
});

const parser = ProseMirrorDOMParser.fromSchema(schema);
const serializer = DOMSerializer.fromSchema(schema);

function htmlToDoc(html: string): ProseMirrorNode {
  const container = document.createElement('div');
  container.innerHTML = html;
  return parser.parse(container);
}

function docToHtml(doc: ProseMirrorNode): string {
  const fragment = serializer.serializeFragment(doc.content);
  const container = document.createElement('div');
  container.appendChild(fragment);
  return container.innerHTML;
}

function insertTableCommand(rows = 2, columns = 2): Command {
  return (state, dispatch) => {
    const table = schema.nodes['table'];
    const row = schema.nodes['table_row'];
    const cell = schema.nodes['table_cell'];
    const header = schema.nodes['table_header'];
    if (!table || !row || !cell || !header) return false;
    const rowNodes = [];
    for (let r = 0; r < rows; r += 1) {
      const cells = [];
      for (let c = 0; c < columns; c += 1) {
        const type = r === 0 ? header : cell;
        const paragraph = schema.nodes['paragraph']?.create();
        cells.push(type.create(null, paragraph ? [paragraph] : null));
      }
      rowNodes.push(row.create(null, cells));
    }
    const node = table.create(null, rowNodes);
    if (dispatch) {
      const { $from } = state.selection;
      const tr = state.tr;
      if ($from.depth === 0) {
        tr.insert(Math.min(state.doc.content.size, $from.pos), node);
      } else {
        const from = $from.before($from.depth);
        const to = $from.after($from.depth);
        tr.replaceWith(from, to, node);
      }
      dispatch(tr.scrollIntoView());
    }
    return true;
  };
}

/** Accessible toolbar-driven ProseMirror editor limited to the rich-text allow-list. */
@Component({
  selector: 'gelyan-rich-text-editor',
  imports: [MatButtonModule],
  encapsulation: ViewEncapsulation.None,
  template: `
    <div class="rounded-md border border-line bg-surface">
      <div class="flex flex-wrap items-center gap-1 border-b border-line p-2" role="toolbar" aria-label="Mise en forme du contenu">
        <button type="button" mat-stroked-button class="!min-h-8 !px-2 !text-xs" (click)="run(toggleStrong)" [attr.aria-pressed]="markActive('strong')">Gras</button>
        <button type="button" mat-stroked-button class="!min-h-8 !px-2 !text-xs" (click)="run(toggleEm)" [attr.aria-pressed]="markActive('em')">Italique</button>
        <button type="button" mat-stroked-button class="!min-h-8 !px-2 !text-xs" (click)="run(toggleUnderline)" [attr.aria-pressed]="markActive('underline')">Souligné</button>
        <button type="button" mat-stroked-button class="!min-h-8 !px-2 !text-xs" (click)="run(setParagraph)" [attr.aria-pressed]="blockActive('paragraph')">Paragraphe</button>
        <button type="button" mat-stroked-button class="!min-h-8 !px-2 !text-xs" (click)="run(setHeading(2))" [attr.aria-pressed]="blockActive('heading', 2)">Titre 2</button>
        <button type="button" mat-stroked-button class="!min-h-8 !px-2 !text-xs" (click)="run(setHeading(3))" [attr.aria-pressed]="blockActive('heading', 3)">Titre 3</button>
        <button type="button" mat-stroked-button class="!min-h-8 !px-2 !text-xs" (click)="run(toggleBulletList)">Liste à puces</button>
        <button type="button" mat-stroked-button class="!min-h-8 !px-2 !text-xs" (click)="run(toggleOrderedList)">Liste numérotée</button>
        <button type="button" mat-stroked-button class="!min-h-8 !px-2 !text-xs" (click)="run(quoteCommand)">Citation</button>
        <button type="button" mat-stroked-button class="!min-h-8 !px-2 !text-xs" (click)="openLink()">Lien</button>
        <button type="button" mat-stroked-button class="!min-h-8 !px-2 !text-xs" (click)="run(insertTable(2, 2))">Tableau</button>
        <button type="button" mat-stroked-button class="!min-h-8 !px-2 !text-xs" (click)="run(addRow)">Ligne +</button>
        <button type="button" mat-stroked-button class="!min-h-8 !px-2 !text-xs" (click)="run(addColumn)">Colonne +</button>
        <button type="button" mat-stroked-button class="!min-h-8 !px-2 !text-xs" (click)="run(deleteTableCommand)">Supprimer le tableau</button>
        <button type="button" mat-stroked-button class="!min-h-8 !px-2 !text-xs" (click)="run(undoCommand)">Annuler</button>
        <button type="button" mat-stroked-button class="!min-h-8 !px-2 !text-xs" (click)="run(redoCommand)">Rétablir</button>
      </div>
      @if (linkOpen()) {
        <div class="flex flex-wrap items-end gap-2 border-b border-line bg-panel p-2" role="group" aria-label="Insérer un lien">
          <label class="grid gap-1 text-sm">
            Adresse du lien (https://, mailto: ou chemin interne commençant par /)
            <input class="admin-input" type="text" [value]="linkUrl()" (input)="linkUrl.set($any($event.target).value)" autocomplete="off" />
          </label>
          <button type="button" mat-flat-button class="!min-h-8" (click)="applyLink()">Appliquer</button>
          <button type="button" mat-stroked-button class="!min-h-8" (click)="linkOpen.set(false)">Annuler</button>
          @if (linkError()) { <p class="text-sm text-danger-ink" role="alert">{{ linkError() }}</p> }
        </div>
      }
      <div #host class="rich-text-host min-h-56 p-3 text-sm" aria-label="Contenu de la page"></div>
    </div>
  `,
  styles: [`
    .rich-text-host .ProseMirror { outline: none; min-height: 12rem; }
    .rich-text-host .ProseMirror:focus { outline: 2px solid var(--color-focus, #2563eb); outline-offset: 2px; }
    .rich-text-host .ProseMirror p { margin: 0.5rem 0; }
    .rich-text-host .ProseMirror h2 { font-size: 1.25rem; font-weight: 600; margin: 0.75rem 0 0.25rem; }
    .rich-text-host .ProseMirror h3 { font-size: 1.1rem; font-weight: 600; margin: 0.75rem 0 0.25rem; }
    .rich-text-host .ProseMirror ul { list-style: disc; padding-left: 1.5rem; }
    .rich-text-host .ProseMirror ol { list-style: decimal; padding-left: 1.5rem; }
    .rich-text-host .ProseMirror blockquote { border-left: 3px solid #cbd5e1; padding-left: 0.75rem; color: #475569; }
    .rich-text-host .ProseMirror table { border-collapse: collapse; width: 100%; }
    .rich-text-host .ProseMirror td, .rich-text-host .ProseMirror th { border: 1px solid #cbd5e1; padding: 0.25rem 0.5rem; }
  `],
})
export class RichTextEditorComponent {
  readonly value = model<string>('');
  protected readonly linkOpen = signal(false);
  protected readonly linkUrl = signal('');
  protected readonly linkError = signal('');
  protected readonly active = signal(0);
  private readonly host = viewChild.required<ElementRef<HTMLElement>>('host');
  private readonly destroyRef = inject(DestroyRef);
  private view: EditorView | null = null;
  private lastEmitted = '';

  protected readonly toggleStrong: Command = toggleMark(schema.marks['strong']!);
  protected readonly toggleEm: Command = toggleMark(schema.marks['em']!);
  protected readonly toggleUnderline: Command = toggleMark(schema.marks['underline']!);
  protected readonly setParagraph: Command = setBlockType(schema.nodes['paragraph']!);
  protected readonly toggleBulletList: Command = wrapInList(schema.nodes['bullet_list']!);
  protected readonly toggleOrderedList: Command = wrapInList(schema.nodes['ordered_list']!);
  protected readonly quoteCommand: Command = wrapIn(schema.nodes['blockquote']!);
  protected readonly insertTable = insertTableCommand;
  protected readonly addRow: Command = addRowAfter;
  protected readonly addColumn: Command = addColumnAfter;
  protected readonly deleteTableCommand: Command = deleteTable;
  protected readonly undoCommand: Command = undo;
  protected readonly redoCommand: Command = redo;

  constructor() {
    afterNextRender(() => this.mount());
    effect(() => {
      const html = this.value();
      if (!this.view || html === this.lastEmitted) return;
      this.replaceDocument(html);
    });
  }

  private mount(): void {
    const host = this.host().nativeElement;
    let initialDoc: ProseMirrorNode;
    try {
      initialDoc = htmlToDoc(this.value());
    } catch {
      initialDoc = schema.nodes['doc']!.create(null, [schema.nodes['paragraph']!.create()]);
    }
    const editor = this;
    this.view = new EditorView(host, {
      state: EditorState.create({
        doc: initialDoc,
        plugins: [
          history(),
          tableEditing(),
          keymap({
            'Mod-b': toggleMark(schema.marks['strong']!),
            'Mod-i': toggleMark(schema.marks['em']!),
            'Mod-u': toggleMark(schema.marks['underline']!),
            'Mod-z': undo,
            'Mod-y': redo,
            'Shift-Mod-z': redo,
            'Mod-k': () => {
              editor.openLink();
              return true;
            },
            Enter: splitListItem(schema.nodes['list_item']!),
            Tab: chainCommands(goToNextCell(1), sinkListItem(schema.nodes['list_item']!)),
            'Shift-Tab': chainCommands(goToNextCell(-1), liftListItem(schema.nodes['list_item']!)),
          }),
          keymap(baseKeymap),
        ],
      }),
      attributes: {
        role: 'textbox',
        'aria-multiline': 'true',
        'aria-label': 'Contenu de la page',
        spellcheck: 'true',
      },
      dispatchTransaction: (tr: Transaction) => {
        const next = this.view?.state.apply(tr);
        if (!next || !this.view) return;
        this.view.updateState(next);
        this.lastEmitted = docToHtml(next.doc);
        this.value.set(this.lastEmitted);
        this.active.update((n) => n + 1);
      },
    });
    this.destroyRef.onDestroy(() => {
      this.view?.destroy();
      this.view = null;
    });
  }

  private replaceDocument(html: string): void {
    if (!this.view) return;
    try {
      const doc = htmlToDoc(html);
      this.lastEmitted = html;
      this.view.updateState(EditorState.create({
        doc,
        plugins: this.view.state.plugins,
      }));
      this.active.update((n) => n + 1);
    } catch {
      // An invalid fragment is never injected: the editor keeps its current content and the
      // server sanitises anything that is saved.
    }
  }

  protected run(command: Command): void {
    if (!this.view) return;
    command(this.view.state, this.view.dispatch, this.view);
    this.view.focus();
  }

  protected setHeading(level: 2 | 3 | 4): Command {
    return setBlockType(schema.nodes['heading']!, { level });
  }

  protected markActive(name: string): boolean {
    void this.active();
    if (!this.view) return false;
    const mark: MarkType | undefined = schema.marks[name];
    if (!mark) return false;
    const { from, $from, to, empty } = this.view.state.selection;
    if (empty) {
      return Boolean(mark.isInSet(this.view.state.storedMarks ?? $from.marks()));
    }
    return this.view.state.doc.rangeHasMark(from, to, mark);
  }

  protected blockActive(name: string, level?: number): boolean {
    void this.active();
    if (!this.view) return false;
    const { $from } = this.view.state.selection;
    const node = $from.parent;
    if (node.type !== schema.nodes[name]) return false;
    return level === undefined || Number(node.attrs['level']) === level;
  }

  protected openLink(): void {
    if (!this.view) return;
    const { from, to, $from } = this.view.state.selection;
    const href = this.view.state.doc.rangeHasMark(from, to, schema.marks[LINK_MARK]!)
      ? String(schema.marks[LINK_MARK]!.isInSet($from.marks())?.attrs['href'] ?? '')
      : '';
    this.linkUrl.set(href);
    this.linkError.set('');
    this.linkOpen.set(true);
    requestAnimationFrame(() => {
      const input = this.host().nativeElement.closest('gelyan-rich-text-editor')?.querySelector<HTMLInputElement>('input[type="text"]');
      input?.focus();
    });
  }

  protected applyLink(): void {
    if (!this.view) return;
    const href = this.linkUrl().trim();
    if (!/^(https:\/\/|mailto:|\/(?!\/)|#)/.test(href)) {
      this.linkError.set('Utilisez https://, mailto: ou un chemin interne commençant par / (sans //).');
      return;
    }
    const link = schema.marks[LINK_MARK]!;
    const { from, to, empty } = this.view.state.selection;
    const tr = this.view.state.tr;
    if (empty) {
      tr.replaceSelectionWith(schema.text(href, [link.create({ href })]));
    } else {
      tr.addMark(from, to, link.create({ href }));
    }
    this.view.dispatch(tr);
    this.linkOpen.set(false);
    this.view.focus();
  }

  protected applyHeadingFromMenu(event: Event): void {
    const level = Number((event.target as HTMLSelectElement).value);
    if (level === 2 || level === 3 || level === 4) this.run(this.setHeading(level));
  }
}
