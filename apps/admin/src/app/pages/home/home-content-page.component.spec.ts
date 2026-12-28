import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { signal } from '@angular/core';
import { type ComponentFixture, TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import type { AdminHomeContentDto } from '@gelyan/sdk-angular';

import { AdminAuthService } from '../../core/admin-auth.service';
import { AdminScopeService } from '../../core/admin-scope.service';
import { ConfirmActionService } from '../../core/confirm-action.service';
import { homeDraft, homeSections } from './home-content.model';
import { HomeContentPageComponent } from './home-content-page.component';

const URL = '/api/admin/v1/stores/s1/home';

function content(extra: Partial<AdminHomeContentDto> = {}): AdminHomeContentDto {
  return {
    store_id: 's1', revision: 3, layout_key: 'campaign', updated_at: null,
    sections: {
      campaign: {
        enabled: true, wide_media_id: 'm1', mobile_media_id: null, alt: 'Atelier', overline: '', title: 'Hiver', text: '',
        links: [{ label: 'Voir', path: '/c/femme' }],
      },
      departments: { enabled: true },
      new_products: { enabled: true, title: 'Nouveautés', count: 4 },
      editorial: { enabled: true, media_id: null, alt: '', title: 'Notre histoire', text: '', link: null },
      sharing: { media_id: 's1' },
    },
    media: [{ id: 'm1', image: { url: '/media/stores/m1.webp', width: 1600, height: 1000, variants: [] } }],
    broken_link_paths: [],
    preview_departments: [{ label: 'Femme', path: 'femme', image: null }],
    preview_products: [],
    ...extra,
  };
}

it('round-trips the saved home sections through the form model', () => {
  const saved = content();
  expect(homeSections(homeDraft(saved))).toEqual(saved.sections);
});

describe('HomeContentPageComponent', () => {
  let http: HttpTestingController;
  let fixture: ComponentFixture<HomeContentPageComponent>;
  const canManageCms = signal(true);
  const el = () => fixture.nativeElement as HTMLElement;
  const settle = async () => {
    await fixture.whenStable();
    fixture.detectChanges();
  };
  const field = (label: string) =>
    [...el().querySelectorAll('mat-form-field')].find((f) => f.querySelector('mat-label')?.textContent === label)!
      .querySelector<HTMLInputElement>('input, textarea')!;
  const type = async (input: HTMLInputElement, value: string) => {
    input.value = value;
    input.dispatchEvent(new Event('input'));
    await settle();
  };
  const saveButton = () =>
    [...el().querySelectorAll('button')].find((b) => b.textContent?.trim() === 'Enregistrer');
  const sections = () =>
    [...el().querySelectorAll('[data-testid=home-preview] [data-section]')].map((s) => s.getAttribute('data-section'));

  async function open(saved = content(), pages: object[] = []): Promise<void> {
    TestBed.configureTestingModule({
      providers: [
        provideRouter([]), provideHttpClient(), provideHttpClientTesting(),
        { provide: AdminAuthService, useValue: { canManageCms } },
        { provide: ConfirmActionService, useValue: { confirm: async () => true } },
        { provide: AdminScopeService, useValue: { workingStore: signal({ id: 's1', name: 'Boutique France' }) } },
      ],
    });
    http = TestBed.inject(HttpTestingController);
    fixture = TestBed.createComponent(HomeContentPageComponent);
    fixture.detectChanges();
    http.expectOne(URL).flush(saved);
    http.expectOne((r) => r.url.endsWith('/categories/tree')).flush({ store_id: 's1', roots: [] });
    http.expectOne((r) => r.url.endsWith('/cms/pages')).flush(pages);
    await settle();
  }

  beforeEach(() => canManageCms.set(true));
  afterEach(() => http.verify());

  it('previews the price per litre of a new product, like the shop', async () => {
    const products = [{ id: 'p1', name: 'Lessive', price_display: '11,00 €', unit_price_display: '22,00 € / l' }];
    await open(content({ preview_products: products as unknown as AdminHomeContentDto['preview_products'] }));
    expect(el().querySelector('[data-section=new_products]')?.textContent).toContain('soit 22,00 € / l');
  });

  it('previews the sections in the order of the layout, at both widths', async () => {
    await open();
    expect(sections()).toEqual(['campaign', 'departments', 'editorial']);
    el().querySelectorAll<HTMLInputElement>('mat-radio-button input')[2]!.click();
    await settle();
    expect(sections()).toEqual(['campaign', 'editorial', 'departments']);
    // Without text, the editorial band is hidden on a phone.
    el().querySelector<HTMLButtonElement>('mat-button-toggle button')!.click();
    await settle();
    expect(el().querySelector('[data-testid=home-preview]')?.getAttribute('data-width')).toBe('375');
    expect(sections()).toEqual(['campaign', 'departments']);
  });

  it('sends the revision it started from and keeps the edits on a conflict', async () => {
    await open();
    await type(field('Titre de la campagne'), 'Printemps');
    saveButton()!.click();
    const put = http.expectOne(URL);
    expect(put.request.body.expected_revision).toBe(3);
    expect(put.request.body.sections.campaign.title).toBe('Printemps');
    put.flush({ type: 'urn:gelyan:error:home_content_conflict', status: 409 }, { status: 409, statusText: 'Conflict' });
    await settle();
    expect(el().querySelector('[role=alert]')?.textContent).toContain('Une autre personne a enregistré cette page');
    expect(field('Titre de la campagne').value).toBe('Printemps');
    expect(saveButton()!.disabled).toBe(true);

    [...el().querySelectorAll('button')].find((b) => b.textContent?.includes('Recharger'))!.click();
    http.expectOne(URL).flush(content({ revision: 4 }));
    await settle();
    expect(field('Titre de la campagne').value).toBe('Hiver');
    expect(el().querySelector('[role=alert]')).toBeNull();
  });

  it('keeps what is typed while a save is running', async () => {
    await open();
    await type(field('Titre de la campagne'), 'Printemps');
    saveButton()!.click();
    const put = http.expectOne(URL);
    await type(field('Titre de la campagne'), 'Printemps doux');
    const saved = content({ revision: 4 });
    saved.sections.campaign.title = 'Printemps';
    put.flush(saved);
    await settle();
    expect(field('Titre de la campagne').value).toBe('Printemps doux');
    expect(field('Titre du bandeau').value).toBe('Notre histoire');
    expect(saveButton()!.disabled).toBe(false);

    saveButton()!.click();
    const next = http.expectOne(URL);
    expect(next.request.body.expected_revision).toBe(4);
    expect(next.request.body.sections.campaign.title).toBe('Printemps doux');
    const last = content({ revision: 5 });
    last.sections.campaign.title = 'Printemps doux';
    next.flush(last);
    await settle();
    expect(field('Titre de la campagne').value).toBe('Printemps doux');
    expect(saveButton()).toBeUndefined();
  });

  it('refuses external links before saving, marks refused ones and shows broken ones', async () => {
    await open(content({ broken_link_paths: ['/c/femme'] }));
    expect(el().textContent).toContain('Lien cassé');
    expect(el().querySelector('[data-section=campaign]')?.textContent).not.toContain('Voir');
    const path = el().querySelector<HTMLInputElement>('input[aria-label="Premier lien : page de la boutique"]')!;
    await type(path, 'javascript:alert(1)');
    expect(saveButton()!.disabled).toBe(true);
    await type(path, '/c/absente');
    saveButton()!.click();
    http.expectOne(URL).flush(
      { type: 'urn:gelyan:error:invalid_internal_link', status: 422, errors: { 'campaign.links.0.path': ['x'] } },
      { status: 422, statusText: 'Unprocessable' },
    );
    await settle();
    expect(path.getAttribute('aria-invalid')).toBe('true');
    expect(el().querySelector('mat-error')?.textContent).toContain('Choisissez une page en ligne');
  });

  it('forgets a refused link once it is cancelled or edited', async () => {
    await open();
    const path = el().querySelector<HTMLInputElement>('input[aria-label="Premier lien : page de la boutique"]')!;
    const cancel = () => [...el().querySelectorAll('button')].find((b) => b.textContent?.trim() === 'Annuler')!;
    const refuse = async () => {
      await type(path, '/c/bientot');
      saveButton()!.click();
      http.expectOne(URL).flush(
        { type: 'urn:gelyan:error:invalid_internal_link', status: 422, errors: { 'campaign.links.0.path': ['x'] } },
        { status: 422, statusText: 'Unprocessable' },
      );
      await settle();
      expect(saveButton()!.disabled).toBe(true);
    };
    await refuse();
    cancel().click();
    await settle();
    await type(path, '/c/bientot');
    expect(path.getAttribute('aria-invalid')).not.toBe('true');
    expect(saveButton()!.disabled).toBe(false);

    await refuse();
    await type(path, '/c/autre');
    await type(path, '/c/bientot');
    expect(saveButton()!.disabled).toBe(false);
  });

  it('never previews a blank phone page or an untitled fallback', async () => {
    const saved = content();
    saved.sections.campaign.enabled = false;
    saved.sections.departments.enabled = false;
    saved.sections.new_products = { enabled: false, title: '', count: 4 };
    await open(saved);
    el().querySelector<HTMLButtonElement>('mat-button-toggle button')!.click();
    await settle();
    expect(sections()).toEqual(['editorial']);

    const toggles = el().querySelectorAll<HTMLButtonElement>('mat-slide-toggle button');
    toggles[toggles.length - 1]!.click();
    await settle();
    expect(sections()).toEqual(['new_products']);
    expect(el().querySelector('[data-section=new_products]')?.textContent).toContain('Nouveautés');
  });

  it('suggests the legal pages, online before the merchant edits them, but no draft', async () => {
    const page = (slug: string, is_system: boolean, current_version_id: string | null) =>
      ({ id: slug, slug, is_system, current_version_id, display_title: slug });
    await open(content(), [page('garanties', true, null), page('brouillon', false, null), page('histoire', false, 'v1')]);
    const options = [...el().querySelectorAll('datalist option')].map((o) => o.getAttribute('value'));
    expect(options).toContain('/garanties');
    expect(options).toContain('/histoire');
    expect(options).not.toContain('/brouillon');
  });

  it('is read-only without the content permission', async () => {
    canManageCms.set(false);
    await open();
    expect(field('Titre de la campagne').disabled).toBe(true);
    expect(el().textContent).toContain('Votre rôle permet de consulter cette page');
  });
});
