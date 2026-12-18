import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { signal } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { MatSnackBar } from '@angular/material/snack-bar';
import { provideRouter } from '@angular/router';

import { AdminAuthService } from '../core/admin-auth.service';
import { AdminScopeService } from '../core/admin-scope.service';
import { ConfirmActionService } from '../core/confirm-action.service';
import { SINGLE_TERM_COMMA, SearchSettingsPageComponent, singleTerm, splitTerms, synonymDraftProblem } from './search-settings-page.component';

const STORE = '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b02';
const BASE = `/api/admin/v1/stores/${STORE}/search`;

const vocabulary = (overrides: Record<string, unknown> = {}) => ({
  store_id: STORE,
  synonyms: [
    { id: 's1', store_id: STORE, terms: ['pull', 'sweat'], one_way_source: null, updated_at: '2026-12-01T10:00:00Z' },
    { id: 's2', store_id: STORE, terms: ['mérinos'], one_way_source: 'laine', updated_at: '2026-12-01T10:00:00Z' },
  ],
  stop_words: ['de', 'pour'],
  reindex: { state: 'completed', updated_at: '2026-12-16T14:05:00Z' },
  ...overrides,
});

describe('search vocabulary helpers', () => {
  it('splits, normalizes and deduplicates terms', () => {
    expect(splitTerms(' Pull ,  SWEAT  à capuche,pull,, ')).toEqual(['pull', 'sweat à capuche']);
  });

  it('explains invalid drafts in French', () => {
    expect(synonymDraftProblem('group', '', 'pull')).toContain('au moins deux termes');
    expect(synonymDraftProblem('one_way', '', 'mérinos')).toBe('Indiquez le mot recherché.');
    expect(synonymDraftProblem('one_way', 'laine', 'laine')).toContain('au moins un terme');
    expect(synonymDraftProblem('group', '', Array.from({ length: 21 }, (_, i) => `t${i}`).join(','))).toContain('20 termes');
    expect(synonymDraftProblem('group', '', `pull, ${'x'.repeat(65)}`)).toContain('64 caractères');
    expect(synonymDraftProblem('one_way', 'laine', 'mérinos, alpaga')).toBeNull();
  });

  it('counts Unicode code points in synonyms, like the API (R2-014)', () => {
    const emoji = '😀'.repeat(33);
    expect(synonymDraftProblem('group', '', `${emoji}, ${'😁'.repeat(33)}`)).toBeNull();
    expect(synonymDraftProblem('one_way', emoji, 'pull')).toBeNull();
    expect(synonymDraftProblem('group', '', `pull, ${'😀'.repeat(65)}`)).toContain(
      '64 caractères',
    );
  });

  it('never cuts a single-term field at a comma (P14F-015)', () => {
    expect(singleTerm('  Laine   Mérinos ')).toBe('laine mérinos');
    expect(singleTerm('laine, coton')).toBe('laine, coton');
    expect(synonymDraftProblem('one_way', 'laine, coton', 'mérinos')).toBe(SINGLE_TERM_COMMA);
  });
});

describe('SearchSettingsPageComponent', () => {
  let http: HttpTestingController;
  const snack = { open: vi.fn(), dismiss: vi.fn() };
  const confirm = vi.fn(async () => true);

  const workingStore = signal<{ id: string; name: string } | null>(null);

  async function render(role: 'admin' | 'operator' = 'admin', body: object | 'error' = vocabulary()) {
    workingStore.set({ id: STORE, name: 'Boutique France' });
    snack.open.mockClear();
    confirm.mockClear();
    await TestBed.configureTestingModule({
      imports: [SearchSettingsPageComponent],
      providers: [
        provideRouter([]), provideHttpClient(), provideHttpClientTesting(),
        { provide: AdminAuthService, useValue: { canWriteCatalogSchema: () => role === 'admin' } },
        { provide: AdminScopeService, useValue: { workingStore } },
        { provide: MatSnackBar, useValue: snack },
        { provide: ConfirmActionService, useValue: { confirm } },
      ],
    }).compileComponents();
    http = TestBed.inject(HttpTestingController);
    const fixture = TestBed.createComponent(SearchSettingsPageComponent);
    fixture.detectChanges();
    const req = http.expectOne(BASE);
    if (body === 'error') {
      req.flush({ type: 'urn:gelyan:error:internal', status: 500 }, { status: 500, statusText: 'Server Error' });
    } else {
      req.flush(body);
    }
    await fixture.whenStable();
    fixture.detectChanges();
    return { fixture, root: fixture.nativeElement as HTMLElement };
  }

  /** Let pending promises and resource effects run (never waits for an open request). */
  async function settle(fixture: { detectChanges(): void }) {
    for (let i = 0; i < 5; i++) {
      await new Promise((resolve) => setTimeout(resolve, 0));
      fixture.detectChanges();
    }
  }

  function type(root: HTMLElement, testId: string, value: string) {
    const input = root.querySelector<HTMLInputElement>(`[data-testid=${testId}]`)!;
    input.value = value;
    input.dispatchEvent(new Event('input'));
  }

  afterEach(() => http?.verify());

  it('lists synonyms, stop words and the reindex status with fr-FR date and shared labels', async () => {
    const { root } = await render();
    const items = [...root.querySelectorAll('[data-testid=synonym-list] li')].map((li) => li.textContent?.replace(/\s+/g, ' ').trim());
    expect(items[0]).toContain('pull ↔ sweat');
    expect(items[1]).toContain('laine → mérinos');
    expect(root.querySelector('[data-testid=stop-word-list]')?.textContent).toContain('pour');
    expect(root.querySelector('[data-testid=reindex-status]')?.textContent).toContain('Terminé');
    expect(root.textContent).toContain('16 décembre 2026');
    expect(root.textContent).not.toContain('2026-12-16');
    expect(root.textContent).not.toContain('completed');
  });

  it('adds a synonym group and refreshes', async () => {
    const { fixture, root } = await render();
    type(root, 'synonym-terms', 'Pantalon, chino');
    fixture.detectChanges();
    root.querySelector<HTMLFormElement>('[data-testid=synonym-form]')!.dispatchEvent(new Event('submit'));
    const req = http.expectOne(`${BASE}/synonyms`);
    expect(req.request.method).toBe('POST');
    expect(req.request.body).toEqual({ one_way_source: null, terms: ['pantalon', 'chino'] });
    req.flush({ id: 's3', store_id: STORE, terms: ['chino', 'pantalon'], updated_at: '2026-12-17T10:00:00Z' });
    await settle(fixture);
    http.expectOne(BASE).flush(vocabulary({ reindex: { state: 'pending', updated_at: '2026-12-17T10:00:00Z' } }));
    await settle(fixture);
    expect(snack.open).toHaveBeenCalledWith(expect.stringContaining('Synonyme ajouté'), undefined, expect.anything());
    expect(root.querySelector('[data-testid=reindex-status]')?.textContent).toContain('En attente');
    expect(root.querySelector<HTMLButtonElement>('[data-testid=reindex]')?.disabled).toBe(true);
  });

  it('validates a synonym in French without calling the API, then shows a translated API conflict', async () => {
    const { fixture, root } = await render();
    type(root, 'synonym-terms', 'pull');
    fixture.detectChanges();
    root.querySelector<HTMLFormElement>('[data-testid=synonym-form]')!.dispatchEvent(new Event('submit'));
    await settle(fixture);
    const error = root.querySelector('[data-testid=synonym-error]')!;
    expect(error.getAttribute('role')).toBe('alert');
    expect(error.textContent).toContain('au moins deux termes');
    expect(root.querySelector('[data-testid=synonym-terms]')?.getAttribute('aria-describedby')).toContain('synonym-error');

    type(root, 'synonym-terms', 'pull, sweat');
    fixture.detectChanges();
    root.querySelector<HTMLFormElement>('[data-testid=synonym-form]')!.dispatchEvent(new Event('submit'));
    http.expectOne(`${BASE}/synonyms`).flush(
      { type: 'urn:gelyan:error:search_synonym_exists', status: 409, code: 'search_synonym_exists' },
      { status: 409, statusText: 'Conflict' },
    );
    await settle(fixture);
    expect(root.querySelector('[data-testid=synonym-error]')?.textContent).toContain('existe déjà');
  });

  it('edits a one-way synonym', async () => {
    const { fixture, root } = await render();
    const edit = root.querySelector<HTMLButtonElement>('button[aria-label="Modifier le synonyme laine → mérinos"]')!;
    edit.click();
    fixture.detectChanges();
    expect(root.querySelector<HTMLInputElement>('[data-testid=synonym-source]')?.value).toBe('laine');
    type(root, 'synonym-terms', 'mérinos, alpaga');
    fixture.detectChanges();
    root.querySelector<HTMLFormElement>('[data-testid=synonym-form]')!.dispatchEvent(new Event('submit'));
    const req = http.expectOne(`${BASE}/synonyms/s2`);
    expect(req.request.method).toBe('PUT');
    expect(req.request.body).toEqual({ one_way_source: 'laine', terms: ['mérinos', 'alpaga'] });
    req.flush({ id: 's2', store_id: STORE, terms: ['alpaga', 'mérinos'], one_way_source: 'laine', updated_at: '2026-12-17T10:00:00Z' });
    await settle(fixture);
    http.expectOne(BASE).flush(vocabulary());
    await settle(fixture);
  });

  it('confirms before deleting, and encodes a stop word in the path', async () => {
    const { fixture, root } = await render('admin', vocabulary({ stop_words: ['pour / avec'] }));
    root.querySelector<HTMLButtonElement>('button[aria-label="Supprimer le mot vide pour / avec"]')!.click();
    await settle(fixture);
    expect(confirm).toHaveBeenCalledWith(expect.objectContaining({ destructive: true, title: 'Supprimer ce mot vide ?' }));
    const req = http.expectOne(`${BASE}/stop-words/pour%20%2F%20avec`);
    expect(req.request.method).toBe('DELETE');
    req.flush(null, { status: 204, statusText: 'No Content' });
    await settle(fixture);
    http.expectOne(BASE).flush(vocabulary({ stop_words: [] }));
    await settle(fixture);
    expect(root.querySelector('[data-testid=stop-words-empty]')).not.toBeNull();
  });

  it('keeps the synonym when the deletion is not confirmed', async () => {
    const { fixture, root } = await render();
    confirm.mockResolvedValueOnce(false);
    root.querySelector<HTMLButtonElement>('button[aria-label="Supprimer le synonyme pull ↔ sweat"]')!.click();
    await settle(fixture);
    http.expectNone(`${BASE}/synonyms/s1`);
  });

  it('adds a stop word and requests a manual reindex', async () => {
    const { fixture, root } = await render();
    type(root, 'stop-word-input', '  Avec ');
    fixture.detectChanges();
    root.querySelector<HTMLFormElement>('[data-testid=stop-word-form]')!.dispatchEvent(new Event('submit'));
    const add = http.expectOne(`${BASE}/stop-words`);
    expect(add.request.body).toEqual({ word: 'avec' });
    add.flush({ word: 'avec' });
    await settle(fixture);
    http.expectOne(BASE).flush(vocabulary({ stop_words: ['avec', 'de', 'pour'] }));
    await settle(fixture);
    root.querySelector<HTMLButtonElement>('[data-testid=reindex]')!.click();
    const reindex = http.expectOne(`${BASE}/reindex`);
    expect(reindex.request.method).toBe('POST');
    reindex.flush({ state: 'pending', updated_at: '2026-12-17T10:00:00Z' });
    await settle(fixture);
    http.expectOne(BASE).flush(vocabulary({ reindex: { state: 'running', updated_at: '2026-12-17T10:00:01Z' } }));
    await settle(fixture);
    expect(root.querySelector('[data-testid=reindex-status]')?.textContent).toContain('En cours');
  });

  it('refuses a comma in a stop word without calling the API (P14F-015)', async () => {
    const { fixture, root } = await render();
    type(root, 'stop-word-input', 'le, la');
    fixture.detectChanges();
    root.querySelector<HTMLFormElement>('[data-testid=stop-word-form]')!.dispatchEvent(new Event('submit'));
    await settle(fixture);
    http.expectNone(`${BASE}/stop-words`);
    expect(root.querySelector('[data-testid=stop-word-error]')?.textContent).toContain('retirez la virgule');
  });

  it('accepts 33 astral stop-word characters and refuses 65 before the API (R2-014)', async () => {
    const { fixture, root } = await render();
    const accepted = '😀'.repeat(33);
    type(root, 'stop-word-input', accepted);
    fixture.detectChanges();
    root.querySelector<HTMLFormElement>('[data-testid=stop-word-form]')!.dispatchEvent(new Event('submit'));
    const add = http.expectOne(`${BASE}/stop-words`);
    expect(add.request.body).toEqual({ word: accepted });
    add.flush({ word: accepted });
    await settle(fixture);
    http.expectOne(BASE).flush(vocabulary({ stop_words: [accepted] }));
    await settle(fixture);

    type(root, 'stop-word-input', '😀'.repeat(65));
    fixture.detectChanges();
    root.querySelector<HTMLFormElement>('[data-testid=stop-word-form]')!.dispatchEvent(new Event('submit'));
    await settle(fixture);
    http.expectNone(`${BASE}/stop-words`);
    expect(root.querySelector('[data-testid=stop-word-error]')?.textContent).toContain(
      '64 caractères au plus',
    );
  });

  it('drops the drafts and the edit of the previous store on a store switch (P14F-014)', async () => {
    const { fixture, root } = await render();
    type(root, 'stop-word-input', 'avec');
    root.querySelector<HTMLButtonElement>('[data-testid=synonym-list] li button')!.click();
    fixture.detectChanges();
    expect(root.querySelector<HTMLInputElement>('[data-testid=synonym-terms]')?.value).not.toBe('');

    const other = '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b03';
    workingStore.set({ id: other, name: 'Boutique Pro' });
    await settle(fixture);
    http.expectOne(`/api/admin/v1/stores/${other}/search`).flush(vocabulary({ store_id: other, synonyms: [], stop_words: [] }));
    await settle(fixture);
    expect(root.querySelector<HTMLInputElement>('[data-testid=stop-word-input]')?.value).toBe('');
    expect(root.querySelector<HTMLInputElement>('[data-testid=synonym-terms]')?.value).toBe('');
    // Nothing typed on the first store can be sent to the second one.
    root.querySelector<HTMLFormElement>('[data-testid=stop-word-form]')!.dispatchEvent(new Event('submit'));
    await settle(fixture);
    http.expectNone(`/api/admin/v1/stores/${other}/search/stop-words`);
  });

  it('does not announce a late success on the new store (R2-016)', async () => {
    const { fixture, root } = await render('admin', vocabulary({ stop_words: ['avec'] }));
    root.querySelector<HTMLButtonElement>('button[aria-label="Supprimer le mot vide avec"]')!.click();
    await settle(fixture);
    const deletion = http.expectOne(`${BASE}/stop-words/avec`);

    const other = '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b03';
    workingStore.set({ id: other, name: 'Boutique Pro' });
    await settle(fixture);
    http.expectOne(`/api/admin/v1/stores/${other}/search`).flush(
      vocabulary({ store_id: other, synonyms: [], stop_words: [] }),
    );
    await settle(fixture);
    deletion.flush(null, { status: 204, statusText: 'No Content' });
    await settle(fixture);

    expect(snack.open).not.toHaveBeenCalledWith(
      expect.stringContaining('de nouveau pris en compte'),
      undefined,
      expect.anything(),
    );
    http.expectNone(BASE);
  });

  it('is read-only for an operator', async () => {
    const { root } = await render('operator');
    expect(root.querySelector('[data-testid=read-only]')).not.toBeNull();
    expect(root.querySelector('[data-testid=synonym-form]')).toBeNull();
    expect(root.querySelector('[data-testid=reindex]')).toBeNull();
    expect(root.querySelector('button[aria-label^="Supprimer"]')).toBeNull();
  });

  it('shows the failure state and retries', async () => {
    const { fixture, root } = await render('admin', 'error');
    expect(root.querySelector('[data-testid=load-error]')?.textContent).toContain('Impossible de charger');
    root.querySelector<HTMLButtonElement>('[data-testid=retry]')!.click();
    await settle(fixture);
    http.expectOne(BASE).flush(vocabulary({ synonyms: [], stop_words: [], reindex: { state: 'failed', updated_at: null } }));
    await settle(fixture);
    expect(root.querySelector('[data-testid=synonyms-empty]')).not.toBeNull();
    expect(root.querySelector('[data-testid=reindex-status]')?.textContent).toContain('Échec');
  });
});
