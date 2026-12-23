import { HttpErrorResponse, provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { ActivatedRoute, convertToParamMap, provideRouter } from '@angular/router';

import { AdminAuthService } from '../../core/admin-auth.service';
import { adminFieldError } from '../../core/admin-error';
import { AdminScopeService } from '../../core/admin-scope.service';
import { ConfirmActionService } from '../../core/confirm-action.service';
import {
  COUPON_BATCH_STATUS_LABELS,
  COUPON_FORMAT_LABELS,
  COUPON_MODE_LABELS,
  RULE_ACTION_LABELS,
  RULE_ANNOUNCEMENT_LABELS,
  SALES_RULE_STATUS_LABELS,
  couponBatchStatusLabel,
  couponFormatLabel,
  couponModeLabel,
  ruleActionLabel,
  ruleAnnouncementLabel,
  salesRuleStatusLabel,
} from '../../core/admin-status-labels';
import {
  FIELDS_TO_FIX,
  PUBLICATION_KEPT_CHANGING,
  SalesRuleEditPageComponent,
  THRESHOLD_CLASSIFICATION_PENDING,
  announcedScopeConfirmation,
  defaultStartLocal,
  evaluateAnnouncedNotice,
  exceedsOneMinorUnit,
  firstScopeError,
  isAtMostHundred,
  isPositiveDecimal,
  findInvalidAttributeOptionLine,
  findInvalidFreeShippingMethodToken,
  mapServerFieldErrors,
  minSubtotalError,
  parseStrictInt,
  BATCH_KEPT_CHANGING,
} from './sales-rule-edit-page.component';
import { SalesRuleReferencesComponent } from './sales-rule-references.component';
import { SalesRulesListPageComponent } from './sales-rules-list-page.component';

const CHANNEL_ID = '01950000-0000-7000-8000-000000000001';

const PREVIEW_URL = '/api/admin/v1/marketing/sales-rules/publication-preview';

/** Scope the server computes for an announced draft before it is saved (reviews P14I-008/015). */
function announcedPreview(overrides: Record<string, unknown> = {}) {
  return {
    classification: 'announced',
    affected_count: 37,
    verified_count: 37,
    unverified: [],
    excluded_count: 0,
    excluded: [],
    new_count: 37,
    needs_confirmation: true,
    confirmation_token: 'jeton-a',
    ...overrides,
  };
}

async function microtasks(rounds = 5): Promise<void> {
  for (let i = 0; i < rounds; i++) await Promise.resolve();
}
const GROUP_GUEST_ID = '01950000-0000-7000-8000-000000000010';
const PROD_ID = '01950000-0000-7000-8000-000000000020';

function mockAdminAuth(role = 'admin') {
  return {
    admin: () => ({ id: 'admin-1', email: 'admin@gelyan.test', first_name: 'Admin', last_name: 'Gelyan', role_code: role }),
    isAuthenticated: () => true,
    canManageMarketingRules: () => ['super_admin', 'admin'].includes(role),
    canManageMailQueue: () => ['super_admin', 'admin'].includes(role),
  };
}

function mockScope() {
  return {
    channels: () => [
      { id: CHANNEL_ID, code: 'fr_channel', name: 'Canal France', base_currency: 'EUR', timezone: 'Europe/Paris', stores: [] },
    ],
    workingStore: () => ({ id: 'store-1', channel_id: CHANNEL_ID, code: 'fr', name: 'Boutique France', locale: 'fr-FR', is_active: true }),
    allStores: () => [],
  };
}

describe('Marketing — sales rule labels and Omnibus qualification (P1.4e)', () => {
  it('maps every rule status, coupon mode, action, announcement, batch status, and format to French labels', () => {
    for (const k of Object.keys(SALES_RULE_STATUS_LABELS)) {
      expect(salesRuleStatusLabel(k).label).not.toBe('Statut inconnu');
    }
    for (const k of Object.keys(COUPON_MODE_LABELS)) {
      expect(couponModeLabel(k)).not.toBe('Mode inconnu');
    }
    for (const k of Object.keys(RULE_ACTION_LABELS)) {
      expect(ruleActionLabel(k)).not.toBe('Action inconnue');
    }
    for (const k of Object.keys(RULE_ANNOUNCEMENT_LABELS)) {
      expect(ruleAnnouncementLabel(k)).not.toBe('Portée inconnue');
    }
    for (const k of Object.keys(COUPON_BATCH_STATUS_LABELS)) {
      expect(couponBatchStatusLabel(k).label).not.toBe('Statut inconnu');
    }
    for (const k of Object.keys(COUPON_FORMAT_LABELS)) {
      expect(couponFormatLabel(k)).toBeTruthy();
    }
  });

  it('classifies announced reductions accurately per §4', () => {
    expect(
      evaluateAnnouncedNotice({
        announcement: 'public',
        actionType: 'percent',
        minSubtotal: '',
        minQty: '',
      }).isAnnounced,
    ).toBe(true);

    expect(
      evaluateAnnouncedNotice({
        announcement: 'public',
        actionType: 'fixed_per_item',
        minSubtotal: '',
        minQty: '',
      }).isAnnounced,
    ).toBe(true);

    // Conditional (min_qty or min_subtotal) is NOT announced under §4.
    expect(
      evaluateAnnouncedNotice({
        announcement: 'public',
        actionType: 'percent',
        minSubtotal: '',
        minQty: '3',
      }).isAnnounced,
    ).toBe(false);

    // Personal code is NOT announced.
    expect(
      evaluateAnnouncedNotice({
        announcement: 'personal',
        actionType: 'percent',
        minSubtotal: '',
        minQty: '',
      }).isAnnounced,
    ).toBe(false);

    // fixed_cart / free_shipping are NOT announced per-item reductions.
    expect(
      evaluateAnnouncedNotice({
        announcement: 'public',
        actionType: 'fixed_cart',
        minSubtotal: '',
        minQty: '',
      }).isAnnounced,
    ).toBe(false);
  });

  it('rejects malformed free_shipping_methods and attribute_options entries instead of dropping them silently', () => {
    expect(findInvalidFreeShippingMethodToken('')).toBeNull();
    expect(findInvalidFreeShippingMethodToken('standard:flat_rate\ncolissimo:home')).toBeNull();
    expect(findInvalidFreeShippingMethodToken('standard_flat_rate')).toBe('standard_flat_rate');
    expect(findInvalidFreeShippingMethodToken('standard:')).toBe('standard:');
    expect(findInvalidFreeShippingMethodToken(':flat_rate')).toBe(':flat_rate');
    expect(findInvalidFreeShippingMethodToken('a:b:c')).toBe('a:b:c');

    expect(findInvalidAttributeOptionLine('')).toBeNull();
    expect(findInvalidAttributeOptionLine('color=noir,granite\nsize=m')).toBeNull();
    expect(findInvalidAttributeOptionLine('color_noir')).toBe('color_noir');
    expect(findInvalidAttributeOptionLine('color=')).toBe('color=');
    expect(findInvalidAttributeOptionLine('=noir')).toBe('=noir');
  });
});

describe('Marketing — review fixes (P1.4e)', () => {
  it('CR-08: surfaces the French field message of a refused batch', () => {
    const err = new HttpErrorResponse({
      status: 422,
      error: {
        type: 'urn:gelyan:error:validation_failed',
        errors: { code_length: ['Codes trop courts pour cette quantité : ils seraient faciles à deviner.'] },
      },
    });
    expect(adminFieldError(err, 'code_length')).toContain('Codes trop courts');
    expect(adminFieldError(err, 'quantity')).toBeNull();
    expect(adminFieldError(new Error('x'), 'code_length')).toBeNull();
  });

  it('CR-11: pre-fills the start time in the channel time zone, not a hard-coded one', () => {
    const instant = new Date('2026-12-16T12:00:00Z');
    expect(defaultStartLocal('Europe/Paris', instant)).toBe('2026-12-16T13:00');
    expect(defaultStartLocal('America/Guadeloupe', instant)).toBe('2026-12-16T08:00');
    expect(defaultStartLocal('Indian/Reunion', instant)).toBe('2026-12-16T16:00');
  });

  it('CR-11: compares decimal strings without floating-point arithmetic', () => {
    expect(isPositiveDecimal('0')).toBe(false);
    expect(isPositiveDecimal('0.0000')).toBe(false);
    expect(isPositiveDecimal('0.0001')).toBe(true);
    expect(isPositiveDecimal('12')).toBe(true);
    expect(isAtMostHundred('99.9999')).toBe(true);
    expect(isAtMostHundred('100')).toBe(true);
    expect(isAtMostHundred('100.0000')).toBe(true);
    expect(isAtMostHundred('100.0001')).toBe(false);
    expect(isAtMostHundred('250')).toBe(false);
  });
});

describe('Marketing — independent review fixes (P14E)', () => {
  it('P14E-023: parses whole integers only', () => {
    expect(parseStrictInt('')).toBeUndefined();
    expect(parseStrictInt(' 12 ')).toBe(12);
    expect(parseStrictInt('2.5')).toBeNull();
    expect(parseStrictInt('1e2')).toBeNull();
    expect(parseStrictInt('3 x')).toBeNull();
    expect(parseStrictInt('-1')).toBeNull();
    expect(parseStrictInt('0', 1)).toBeNull();
    expect(parseStrictInt('2147483648')).toBeNull();
  });

  it('P14E-008: refuses a minimum subtotal it cannot read instead of dropping it', () => {
    expect(minSubtotalError('')).toBeNull();
    expect(minSubtotalError('150,00')).toBeNull();
    expect(minSubtotalError('150 €')).toContain('montant valide');
    expect(minSubtotalError('-5')).toContain('montant valide');
  });

  it('P14E-024: maps server 422 keys to form fields with French messages', () => {
    const mapped = mapServerFieldErrors({
      valid_to: ['must be strictly after valid_from'],
      'conditions.min_subtotal': ['Le sous-total doit être positif.'],
      unknown_key: ['x'],
    });
    expect(mapped.validToLocal).toBe('Valeur refusée par le serveur : vérifiez ce champ.');
    expect(mapped.minSubtotal).toBe('Le sous-total doit être positif.');
    expect(Object.keys(mapped)).toHaveLength(2);
  });

  it('P14E-058/059: one minor unit is no condition and an automatic rule is never personal', () => {
    const base = { announcement: 'public' as const, actionType: 'percent' as const, minQty: '' };
    expect(evaluateAnnouncedNotice({ ...base, minSubtotal: '0.01' }).isAnnounced).toBe(true);
    expect(evaluateAnnouncedNotice({ ...base, minSubtotal: '0,01' }).isAnnounced).toBe(true);
    expect(evaluateAnnouncedNotice({ ...base, minSubtotal: '0.02' }).isAnnounced).toBe(false);
    expect(evaluateAnnouncedNotice({ ...base, minSubtotal: '1', minorUnits: 0 }).isAnnounced).toBe(true);
    expect(evaluateAnnouncedNotice({ ...base, minSubtotal: '0.002', minorUnits: 3 }).isAnnounced).toBe(false);
    expect(
      evaluateAnnouncedNotice({ ...base, minSubtotal: '', announcement: 'personal', couponMode: 'automatic' })
        .isAnnounced,
    ).toBe(true);
    expect(
      evaluateAnnouncedNotice({ ...base, minSubtotal: '', announcement: 'personal', couponMode: 'single_code' })
        .isAnnounced,
    ).toBe(false);
    expect(exceedsOneMinorUnit('0.010', 2)).toBe(false);
    expect(exceedsOneMinorUnit('150', 2)).toBe(true);
  });

  it('P1.4i: shows the first refusal of the scope fields as the save error', () => {
    expect(firstScopeError(null)).toBeNull();
    expect(firstScopeError({ name: ['Nom requis'] })).toBeNull();
    expect(
      firstScopeError({ 'progressive_steps[1].action_value': ['La remise augmente à chaque palier.'] }),
    ).toBe('La remise augmente à chaque palier.');
    expect(firstScopeError({ personal_reason: ['Indiquez pourquoi cette offre est personnelle.'] })).toContain(
      'personnelle',
    );
  });

  it('P14E-004: a minimum of one item keeps a public reduction announced', () => {
    const base = { announcement: 'public' as const, actionType: 'percent' as const, minSubtotal: '' };
    expect(evaluateAnnouncedNotice({ ...base, minQty: '1' }).isAnnounced).toBe(true);
    expect(evaluateAnnouncedNotice({ ...base, minQty: '0', minSubtotal: '0' }).isAnnounced).toBe(true);
    expect(evaluateAnnouncedNotice({ ...base, minQty: '2' }).isAnnounced).toBe(false);
    expect(evaluateAnnouncedNotice({ ...base, minQty: '', minSubtotal: '50' }).isAnnounced).toBe(false);
  });
});

describe('SalesRulesListPageComponent (P1.4e)', () => {
  afterEach(() => {
    TestBed.inject(HttpTestingController).verify();
  });

  it('shows server status badges and hides delete on rules already used by orders', async () => {
    TestBed.configureTestingModule({
      providers: [
        provideRouter([]),
        provideHttpClient(),
        provideHttpClientTesting(),
        { provide: AdminAuthService, useValue: mockAdminAuth('admin') },
        { provide: AdminScopeService, useValue: mockScope() },
      ],
    });
    const http = TestBed.inject(HttpTestingController);
    const fixture = TestBed.createComponent(SalesRulesListPageComponent);
    fixture.detectChanges();

    const req = http.expectOne((r) => r.url === '/api/admin/v1/marketing/sales-rules');
    req.flush({
      items: [
        {
          id: 'rule-used',
          channel_id: CHANNEL_ID,
          channel_code: 'fr_channel',
          channel_name: 'Canal France',
          currency_code: 'EUR',
          name: 'Offre bienvenue',
          label: 'Bienvenue -10 %',
          is_active: true,
          status: 'active',
          valid_from: '2026-01-01T00:00:00Z',
          coupon_mode: 'single_code',
          announcement: 'personal',
          classification: 'conditional',
          publication: { status: 'inactive', affected_count: 0, ready_count: 0, reasons: [] },
          priority: 10,
          stop_further_rules: false,
          action_type: 'percent',
          action_value: '10',
          action_value_display: '10 %',
          single_coupon_code: 'BIENVENUE10',
          uses_count: 4,
          has_orders: true,
          created_at: '2026-01-01T00:00:00Z',
          updated_at: '2026-01-01T00:00:00Z',
        },
        {
          id: 'rule-unused',
          channel_id: CHANNEL_ID,
          channel_code: 'fr_channel',
          channel_name: 'Canal France',
          currency_code: 'EUR',
          name: 'Brouillon été',
          label: 'Été -5 €',
          is_active: false,
          status: 'inactive',
          valid_from: '2026-06-01T00:00:00Z',
          coupon_mode: 'automatic',
          announcement: 'public',
          classification: 'conditional',
          publication: { status: 'inactive', affected_count: 0, ready_count: 0, reasons: [] },
          priority: 20,
          stop_further_rules: false,
          action_type: 'fixed_cart',
          action_value: '5',
          action_value_display: '5,00\u202F€',
          uses_count: 0,
          has_orders: false,
          created_at: '2026-01-01T00:00:00Z',
          updated_at: '2026-01-01T00:00:00Z',
        },
      ],
      total: 2,
      page: 1,
      per_page: 20,
    });
    await fixture.whenStable();
    fixture.detectChanges();

    const el = fixture.nativeElement as HTMLElement;
    expect(el.textContent).toContain('Active');
    expect(el.textContent).toContain('Inactive');
    expect(el.textContent).not.toContain('Réduction annoncée');
    expect(el.textContent).toContain('5,00\u202F€');
    expect(el.textContent).not.toContain('5 EUR');
    // Only the unused rule offers deletion (rule-used has has_orders=true).
    const deleteBtns = el.querySelectorAll('[data-testid="delete-rule-btn"]');
    expect(deleteBtns.length).toBe(1);
    const deactivateBtns = el.querySelectorAll('[data-testid="deactivate-rule-btn"]');
    expect(deactivateBtns.length).toBe(1);
  });
});

describe('SalesRuleEditPageComponent (P1.4e)', () => {
  afterEach(() => {
    TestBed.inject(HttpTestingController).verify();
  });

  it('displays priority conflict inline on the priority field and shows guest-email weak-check notice', async () => {
    let confirmAnswer = false;
    const confirmScope = vi.fn(async () => confirmAnswer);
    TestBed.configureTestingModule({
      providers: [
        provideRouter([]),
        provideHttpClient(),
        provideHttpClientTesting(),
        { provide: AdminAuthService, useValue: mockAdminAuth('admin') },
        { provide: AdminScopeService, useValue: mockScope() },
        { provide: ConfirmActionService, useValue: { confirm: confirmScope } },
      ],
    });
    const http = TestBed.inject(HttpTestingController);
    const fixture = TestBed.createComponent(SalesRuleEditPageComponent);
    fixture.detectChanges();

    http.expectOne('/api/admin/v1/customer-groups').flush({
      items: [{ id: GROUP_GUEST_ID, code: 'guest', name: 'Guest' }],
    });
    http.expectOne((r) => r.url === '/api/admin/v1/categories/tree').flush({ roots: [] });
    http.expectOne((r) => r.url === '/api/admin/v1/products').flush({
      items: [
        { id: 'draft-1', sku: 'DRAFT-1', name: 'Brouillon', status: 'draft', product_type: 'simple' },
        { id: 'cfg-1', sku: 'CFG-1', name: 'Parent', status: 'active', product_type: 'configurable', price_display: '79,90\u202F€' },
        { id: PROD_ID, sku: 'SKU-1', name: 'Pull', status: 'active', product_type: 'simple', price_display: '89,90\u202F€' },
      ],
      total: 3,
      page: 1,
      per_page: 100,
    });
    await fixture.whenStable();
    fixture.detectChanges();

    const comp = fixture.componentInstance as unknown as {
      model: { update: (fn: (m: Record<string, unknown>) => Record<string, unknown>) => void };
      save: () => Promise<void>;
    };
    comp.model.update((m) => ({
      ...m,
      name: 'Conflit priorité',
      labelFr: 'Remise -10 %',
      singleCouponCode: 'CONFLIT10',
      usesPerGuestEmail: '1',
    }));
    fixture.detectChanges();

    const el = fixture.nativeElement as HTMLElement;
    expect(el.querySelector('[data-testid="guest-email-warning"]')).not.toBeNull();

    // Review CR-02: an automatic rule cannot carry a guest-email limit (the e-mail is only known at
    // checkout), so the field and its notice disappear in that mode.
    comp.model.update((m) => ({ ...m, couponMode: 'automatic' }));
    fixture.detectChanges();
    expect(el.querySelector('[data-testid="rule-uses-per-guest-email"]')).toBeNull();
    expect(el.querySelector('[data-testid="guest-email-warning"]')).toBeNull();
    comp.model.update((m) => ({ ...m, couponMode: 'single_code' }));
    fixture.detectChanges();
    expect(el.querySelector('[data-testid="announced-qualification-callout"]')?.textContent).toContain(
      'Réduction annoncée : prix de référence sur 30 jours',
    );

    // P1.4i: an announced reduction is published only once the scope the server computed for this
    // draft is confirmed.
    const declined = comp.save();
    await microtasks();
    const preview = http.expectOne({ method: 'POST', url: PREVIEW_URL });
    expect(preview.request.body.rule.single_coupon_code).toBe('CONFLIT10');
    preview.flush(announcedPreview());
    await declined;
    fixture.detectChanges();
    expect(confirmScope).toHaveBeenCalledTimes(1);
    expect(confirmScope.mock.calls[0]).toEqual([
      expect.objectContaining({ message: expect.stringContaining('37 produits concernés') }),
    ]);
    http.expectNone({ method: 'POST', url: '/api/admin/v1/marketing/sales-rules' });

    // A shared code cannot be personal: refused before any request.
    comp.model.update((m) => ({ ...m, announcement: 'personal' }));
    await comp.save();
    fixture.detectChanges();
    http.expectNone({ method: 'POST', url: '/api/admin/v1/marketing/sales-rules' });
    expect(el.querySelector('[data-testid="rule-save-error"]')?.textContent).toContain('codes générés');

    comp.model.update((m) => ({ ...m, announcement: 'public' }));
    confirmAnswer = true;
    fixture.detectChanges();
    const savePromise = comp.save();
    await microtasks();
    http.expectOne({ method: 'POST', url: PREVIEW_URL }).flush(announcedPreview());
    await microtasks();
    fixture.detectChanges();
    const postReq = http.expectOne({ method: 'POST', url: '/api/admin/v1/marketing/sales-rules' });
    postReq.flush(
      {
        type: 'urn:gelyan:error:sales_rule_priority_conflict',
        title: 'Conflict',
        status: 409,
        detail: 'priority conflict',
      },
      { status: 409, statusText: 'Conflict' },
    );
    await savePromise;
    fixture.detectChanges();

    expect(el.querySelector('[data-testid="rule-priority-input"]')?.getAttribute('aria-invalid')).toBe('true');
    expect(el.querySelector('[data-testid="rule-priority-conflict-error"]')?.textContent).toContain('priorité');
    expect(el.querySelector('[data-testid="rule-save-error"]')?.textContent).toContain('priorité');
  });

  it('P1.4i: refreshes the publication while its references are prepared, without touching the form', async () => {
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] });
    TestBed.configureTestingModule({
      providers: [
        provideRouter([]),
        provideHttpClient(),
        provideHttpClientTesting(),
        { provide: ActivatedRoute, useValue: { snapshot: { paramMap: convertToParamMap({ id: 'rule-1' }) } } },
        { provide: AdminAuthService, useValue: mockAdminAuth('admin') },
        { provide: AdminScopeService, useValue: mockScope() },
        { provide: ConfirmActionService, useValue: { confirm: vi.fn(async () => true) } },
      ],
    });
    const http = TestBed.inject(HttpTestingController);
    const detail = (status: string, ready: number) => ({
      id: 'rule-1',
      name: 'Noël',
      label_i18n: { 'fr-FR': 'Noël -20 %' },
      announced_qualification: { is_announced: true, reason_code: 'announced', explanation_fr: 'Réduction annoncée' },
      announcement: 'public',
      classification: 'announced',
      action_type: 'percent',
      action_value: '20',
      action_value_display: '20 %',
      applies_to_shipping: false,
      channel_id: CHANNEL_ID,
      channel_code: 'fr_channel',
      channel_name: 'Canal France',
      channel_tax_included: true,
      channel_timezone: 'Europe/Paris',
      conditions: {},
      coupon_mode: 'single_code',
      single_coupon_code: 'NOEL20',
      currency_code: 'EUR',
      currency_minor_units: 2,
      customer_group_ids: [GROUP_GUEST_ID],
      free_shipping_methods: [],
      has_orders: false,
      individual_distribution_confirmed: false,
      is_active: true,
      priority: 100,
      progressive_steps: [],
      publication: { status, affected_count: 37, ready_count: ready, reasons: [] },
      review_previous_active: false,
      status: 'active',
      stop_further_rules: false,
      uses_count: 0,
      valid_from: '2026-12-21T08:30:00Z',
      valid_from_local: '2026-12-21T09:30',
      created_at: '2026-12-21T08:30:00Z',
      updated_at: '2026-12-21T08:30:00Z',
    });
    const fixture = TestBed.createComponent(SalesRuleEditPageComponent);
    let publication = detail('warming', 0);
    let detailReads = 0;
    // Answers every request the page makes; no `whenStable`, which would wait for the polling.
    const settle = async () => {
      for (let round = 0; round < 5; round++) {
        fixture.detectChanges();
        for (const req of http.match(() => true)) {
          const url = req.request.url;
          if (url === '/api/admin/v1/marketing/sales-rules/rule-1') {
            detailReads++;
            req.flush(publication);
          } else if (url === '/api/admin/v1/customer-groups') {
            req.flush({ items: [{ id: GROUP_GUEST_ID, code: 'guest', name: 'Guest' }] });
          } else if (url === '/api/admin/v1/categories/tree') {
            req.flush({ roots: [] });
          } else {
            req.flush({ items: [], total: 0, page: 1, per_page: 25 });
          }
        }
        await Promise.resolve();
      }
      fixture.detectChanges();
    };
    await settle();
    const el = fixture.nativeElement as HTMLElement;
    expect(detailReads).toBe(1);
    expect(el.querySelector('[data-testid=rule-publication]')?.textContent).toContain('en préparation');

    const comp = fixture.componentInstance as unknown as {
      model: { update: (fn: (m: Record<string, unknown>) => Record<string, unknown>) => void };
    };
    comp.model.update((m) => ({ ...m, name: 'Noël (brouillon en cours)' }));
    publication = detail('ready', 37);
    vi.advanceTimersByTime(3000);
    await settle();
    expect(detailReads).toBe(2);
    expect(el.querySelector('[data-testid=rule-publication-counts]')?.textContent).toContain('37 produit(s)');
    expect(el.querySelector<HTMLInputElement>('[data-testid=rule-name-input]')?.value).toBe('Noël (brouillon en cours)');

    vi.advanceTimersByTime(9000);
    await settle();
    expect(detailReads).toBe(2);
    vi.useRealTimers();
  });

  it('P1.4i: an incomplete history refusal leaves the start date once the draft is no longer announced', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout'] });
    TestBed.configureTestingModule({
      providers: [
        provideRouter([]),
        provideHttpClient(),
        provideHttpClientTesting(),
        { provide: AdminAuthService, useValue: mockAdminAuth('admin') },
        { provide: AdminScopeService, useValue: mockScope() },
        { provide: ConfirmActionService, useValue: { confirm: vi.fn(async () => true) } },
      ],
    });
    const http = TestBed.inject(HttpTestingController);
    const fixture = TestBed.createComponent(SalesRuleEditPageComponent);
    fixture.detectChanges();
    http.expectOne('/api/admin/v1/customer-groups').flush({
      items: [{ id: GROUP_GUEST_ID, code: 'guest', name: 'Guest' }],
    });
    http.expectOne((r) => r.url === '/api/admin/v1/categories/tree').flush({ roots: [] });
    http
      .expectOne((r) => r.url === '/api/admin/v1/products')
      .flush({ items: [], total: 0, page: 1, per_page: 100 });
    await fixture.whenStable();
    fixture.detectChanges();

    const comp = fixture.componentInstance as unknown as {
      model: { update: (fn: (m: Record<string, unknown>) => Record<string, unknown>) => void };
      save: () => Promise<void>;
    };
    comp.model.update((m) => ({ ...m, name: 'Noël', labelFr: 'Noël -20 %', singleCouponCode: 'NOEL20' }));
    fixture.detectChanges();

    const savePromise = comp.save();
    await microtasks();
    http.expectOne({ method: 'POST', url: PREVIEW_URL }).flush(announcedPreview());
    await microtasks();
    fixture.detectChanges();
    http.expectOne({ method: 'POST', url: '/api/admin/v1/marketing/sales-rules' }).flush(
      {
        type: 'urn:gelyan:error:validation_failed',
        title: 'Unprocessable Entity',
        status: 422,
        errors: {
          valid_from: ['Historique incomplet : 30 jours complets de prix enregistrés doivent précéder le lancement.'],
        },
      },
      { status: 422, statusText: 'Unprocessable Entity' },
    );
    await savePromise;
    fixture.detectChanges();
    vi.runAllTimers();

    const el = fixture.nativeElement as HTMLElement;
    const start = el.querySelector<HTMLInputElement>('[data-testid="rule-valid-from"]');
    expect(start?.getAttribute('aria-invalid')).toBe('true');
    expect(start?.closest('mat-form-field')?.textContent).toContain('Historique incomplet');

    // Submitting the same draft again asks the server again: the history may be complete by now.
    el.querySelector('form')!.dispatchEvent(new Event('submit', { cancelable: true }));
    await microtasks();
    http.expectOne({ method: 'POST', url: PREVIEW_URL }).flush(announcedPreview());
    await microtasks();
    fixture.detectChanges();
    http.expectOne({ method: 'POST', url: '/api/admin/v1/marketing/sales-rules' }).flush(
      {
        type: 'urn:gelyan:error:validation_failed',
        title: 'Unprocessable Entity',
        status: 422,
        errors: {
          valid_from: ['Historique incomplet : 30 jours complets de prix enregistrés doivent précéder le lancement.'],
        },
      },
      { status: 422, statusText: 'Unprocessable Entity' },
    );
    for (let i = 0; i < 5; i++) await Promise.resolve();
    fixture.detectChanges();
    vi.runAllTimers();
    expect(start?.getAttribute('aria-invalid')).toBe('true');

    // A whole-cart amount is not announced: the refusal no longer applies to the same start date.
    comp.model.update((m) => ({ ...m, actionType: 'fixed_cart' }));
    fixture.detectChanges();
    expect(start?.getAttribute('aria-invalid')).toBe('false');
    expect(start?.closest('mat-form-field')?.textContent).not.toContain('Historique incomplet');
    vi.useRealTimers();
  });

  it('P14E-046: shows a refused carrier under its field, focuses it, and clears it once edited', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout'] });
    TestBed.configureTestingModule({
      providers: [
        provideRouter([]),
        provideHttpClient(),
        provideHttpClientTesting(),
        { provide: AdminAuthService, useValue: mockAdminAuth('admin') },
        { provide: AdminScopeService, useValue: mockScope() },
      ],
    });
    const http = TestBed.inject(HttpTestingController);
    const fixture = TestBed.createComponent(SalesRuleEditPageComponent);
    fixture.detectChanges();
    http.expectOne('/api/admin/v1/customer-groups').flush({
      items: [{ id: GROUP_GUEST_ID, code: 'guest', name: 'Guest' }],
    });
    http.expectOne((r) => r.url === '/api/admin/v1/categories/tree').flush({ roots: [] });
    http
      .expectOne((r) => r.url === '/api/admin/v1/products')
      .flush({ items: [], total: 0, page: 1, per_page: 100 });
    await fixture.whenStable();
    fixture.detectChanges();

    const comp = fixture.componentInstance as unknown as {
      model: { update: (fn: (m: Record<string, unknown>) => Record<string, unknown>) => void };
      save: () => Promise<void>;
    };
    comp.model.update((m) => ({
      ...m,
      name: 'Livraison offerte',
      labelFr: 'Livraison offerte',
      singleCouponCode: 'LIVRAISON',
      actionType: 'free_shipping',
      freeShippingMethodsText: 'inconnu:standard',
    }));
    fixture.detectChanges();

    const savePromise = comp.save();
    fixture.detectChanges();
    http.expectOne({ method: 'POST', url: '/api/admin/v1/marketing/sales-rules' }).flush(
      {
        type: 'urn:gelyan:error:validation_failed',
        title: 'Unprocessable Entity',
        status: 422,
        errors: {
          free_shipping_methods: ['Transporteur inconnu « inconnu » : choisissez un transporteur activé.'],
        },
      },
      { status: 422, statusText: 'Unprocessable Entity' },
    );
    await savePromise;
    fixture.detectChanges();
    vi.runAllTimers();

    const el = fixture.nativeElement as HTMLElement;
    const textarea = el.querySelector<HTMLTextAreaElement>('[data-testid="action-free-shipping-methods"]');
    expect(textarea?.getAttribute('aria-invalid')).toBe('true');
    expect(textarea?.closest('mat-form-field')?.textContent).toContain('Transporteur inconnu « inconnu »');
    expect(document.activeElement).toBe(textarea);

    comp.model.update((m) => ({ ...m, freeShippingMethodsText: 'standard:flat_rate' }));
    fixture.detectChanges();
    expect(textarea?.closest('mat-form-field')?.textContent).not.toContain('Transporteur inconnu');
    vi.useRealTimers();
  });
});

describe('Announced scope confirmation text (P14I-008, P14I-015)', () => {
  it('builds the confirmation from the scope the server computed', () => {
    const message = announcedScopeConfirmation(
      announcedPreview({
        affected_count: 1,
        excluded_count: 3,
        new_count: 2,
        excluded: [
          { product_id: 'p1', sku: 'FRAISES', reason: 'perishable' },
          { product_id: 'p2', sku: 'NEUF', reason: 'coverage' },
        ],
      }) as never,
      false,
    );
    expect(message).toContain('1 produit concerné, 3 produits exclus.');
    expect(message).toContain('étend la campagne à 2 nouveaux produits');
    expect(message).toContain('FRAISES (denrée périssable, toujours vendue à son prix courant)');
    expect(message).toContain('NEUF (moins de 30 jours d’historique de prix) et 1 autre.');
    expect(message).not.toContain('perishable');
    expect(announcedScopeConfirmation(announcedPreview() as never, true)).not.toContain('étend');
  });

  it('tells verified reference prices from those still unknown (P14I-062)', () => {
    const message = announcedScopeConfirmation(
      announcedPreview({
        affected_count: 4,
        verified_count: 1,
        unverified: [
          { product_id: 'p1', sku: 'PULL', partial: false, next_check_at: '2027-02-14T09:00:00Z' },
          { product_id: 'p2', sku: 'GANT', partial: true },
        ],
      }) as never,
      true,
    );
    expect(message).toContain('Prix de référence vérifié pour 1 produit sur 4.');
    expect(message).toContain('reste vendu à son prix courant');
    expect(message).toContain('PULL (vérifiable à partir du 14 février 2027 à ');
    expect(message).not.toContain('2027-02-14T');
    expect(message).toContain('GANT (pour une partie des clients, date encore inconnue) et 1 autre.');
    expect(announcedScopeConfirmation(announcedPreview() as never, true)).toContain(
      'Prix de référence vérifié pour tous les produits concernés.',
    );
    const scheduled = announcedScopeConfirmation(
      announcedPreview({ verified_count: undefined }) as never,
      true,
    );
    expect(scheduled).toContain('seront vérifiés au lancement');
    expect(scheduled).not.toContain('tous les produits');
  });

  it('tells added customer groups and destinations apart from new products (P14I-042)', () => {
    const names: Record<string, string> = { g1: 'Professionnels', g2: 'Membres' };
    const message = announcedScopeConfirmation(
      announcedPreview({
        affected_count: 1,
        new_count: 0,
        added_customer_group_ids: ['g1', 'g2'],
        added_destination_countries: ['BE', 'DE', 'XI'],
      }) as never,
      false,
      (id) => names[id] ?? 'groupe inconnu',
    );
    expect(message).not.toContain('nouveau produit');
    expect(message).toContain('Nouveaux groupes de clients : Professionnels, Membres.');
    // Northern Ireland is named like in the references tab, never by its code (P14I-053).
    expect(message).toContain('Nouvelles destinations : Belgique, Allemagne, Irlande du Nord.');
    expect(message).not.toContain('BE');
    expect(message).not.toContain('XI');
    const lifted = announcedScopeConfirmation(
      announcedPreview({ new_count: 0, opens_all_destination_countries: true }) as never,
      false,
    );
    expect(lifted).toContain('la limite par pays de livraison est levée');
    expect(lifted).not.toContain('groupes de clients');
  });

  it('never calls a minimum subtotal conditional on its own', () => {
    const base = { announcement: 'public' as const, actionType: 'percent' as const, minQty: '' };
    const notice = evaluateAnnouncedNotice({ ...base, minSubtotal: '0.02' });
    expect(notice.explanation).toBe(THRESHOLD_CLASSIFICATION_PENDING);
    expect(notice.explanation).not.toContain('prix courant.');
  });

});

describe('Announced scope confirmation before saving (P14I-008, P14I-015)', () => {
  afterEach(() => {
    TestBed.inject(HttpTestingController).verify();
  });

  async function openDraft(confirm: ReturnType<typeof vi.fn>) {
    TestBed.configureTestingModule({
      providers: [
        provideRouter([]),
        provideHttpClient(),
        provideHttpClientTesting(),
        { provide: AdminAuthService, useValue: mockAdminAuth('admin') },
        { provide: AdminScopeService, useValue: mockScope() },
        { provide: ConfirmActionService, useValue: { confirm } },
      ],
    });
    const http = TestBed.inject(HttpTestingController);
    const fixture = TestBed.createComponent(SalesRuleEditPageComponent);
    fixture.detectChanges();
    http.expectOne('/api/admin/v1/customer-groups').flush({
      items: [{ id: GROUP_GUEST_ID, code: 'guest', name: 'Guest' }],
    });
    http.expectOne((r) => r.url === '/api/admin/v1/categories/tree').flush({ roots: [] });
    http
      .expectOne((r) => r.url === '/api/admin/v1/products')
      .flush({ items: [], total: 0, page: 1, per_page: 100 });
    await fixture.whenStable();
    fixture.detectChanges();
    const comp = fixture.componentInstance as unknown as {
      model: { update: (fn: (m: Record<string, unknown>) => Record<string, unknown>) => void };
      save: () => Promise<void>;
    };
    comp.model.update((m) => ({ ...m, name: 'Seuil', labelFr: 'Seuil -20 %', singleCouponCode: 'SEUIL20' }));
    fixture.detectChanges();
    return { http, fixture, comp };
  }

  it('asks for the scope of a 0,02 € threshold the server classifies as announced', async () => {
    const confirm = vi.fn(async () => false);
    const { http, comp } = await openDraft(confirm);
    comp.model.update((m) => ({ ...m, minSubtotal: '0.02' }));
    const saving = comp.save();
    await microtasks();
    const preview = http.expectOne({ method: 'POST', url: PREVIEW_URL });
    expect(preview.request.body.rule.conditions.min_subtotal).toBe('0.02');
    preview.flush(announcedPreview({ affected_count: 1, new_count: 1 }));
    await saving;
    expect(confirm).toHaveBeenCalledTimes(1);
    http.expectNone({ method: 'POST', url: '/api/admin/v1/marketing/sales-rules' });
  });

  it('saves a 150 € threshold the server classifies as conditional without asking', async () => {
    const confirm = vi.fn(async () => true);
    const { http, fixture, comp } = await openDraft(confirm);
    comp.model.update((m) => ({ ...m, minSubtotal: '150' }));
    const saving = comp.save();
    await microtasks();
    http
      .expectOne({ method: 'POST', url: PREVIEW_URL })
      .flush(announcedPreview({ classification: 'conditional', affected_count: 0, new_count: 0, needs_confirmation: false }));
    await microtasks();
    fixture.detectChanges();
    http.expectOne({ method: 'POST', url: '/api/admin/v1/marketing/sales-rules' }).flush(
      { type: 'urn:gelyan:error:validation_failed', title: 'Unprocessable Entity', status: 422, errors: {} },
      { status: 422, statusText: 'Unprocessable Entity' },
    );
    await saving;
    expect(confirm).not.toHaveBeenCalled();
  });

  it('checks again a threshold edited while the scope was being checked (P14I-043)', async () => {
    const confirm = vi.fn(async () => false);
    const { http, fixture, comp } = await openDraft(confirm);
    comp.model.update((m) => ({ ...m, minSubtotal: '150' }));
    fixture.detectChanges();
    const saving = comp.save();
    await microtasks();
    const first = http.expectOne({ method: 'POST', url: PREVIEW_URL });
    expect(first.request.body.rule.conditions.min_subtotal).toBe('150');
    // The merchant types 0,02 € while the answer for 150 € is on its way.
    const el = fixture.nativeElement as HTMLElement;
    const field = el.querySelector<HTMLInputElement>('[data-testid="cond-min-subtotal"]')!;
    field.value = '0.02';
    field.dispatchEvent(new Event('input'));
    fixture.detectChanges();
    first.flush(
      announcedPreview({ classification: 'conditional', affected_count: 0, new_count: 0, needs_confirmation: false }),
    );
    await microtasks();
    http.expectNone({ method: 'POST', url: '/api/admin/v1/marketing/sales-rules' });
    const second = http.expectOne({ method: 'POST', url: PREVIEW_URL });
    expect(second.request.body.rule.conditions.min_subtotal).toBe('0.02');
    second.flush(announcedPreview({ affected_count: 1, new_count: 1 }));
    await saving;
    expect(confirm).toHaveBeenCalledTimes(1);
    http.expectNone({ method: 'POST', url: '/api/admin/v1/marketing/sales-rules' });
  });

  it('writes the draft that was confirmed, never one edited during the dialog (P14I-043)', async () => {
    let edit: () => void = () => undefined;
    const confirm = vi.fn(async () => {
      edit();
      return true;
    });
    const { http, fixture, comp } = await openDraft(confirm);
    comp.model.update((m) => ({ ...m, minSubtotal: '0.02' }));
    edit = () => {
      edit = () => undefined;
      comp.model.update((m) => ({ ...m, minSubtotal: '0.03' }));
    };
    const saving = comp.save();
    await microtasks();
    http.expectOne({ method: 'POST', url: PREVIEW_URL }).flush(announcedPreview({ affected_count: 1 }));
    await microtasks();
    http.expectNone({ method: 'POST', url: '/api/admin/v1/marketing/sales-rules' });
    const again = http.expectOne({ method: 'POST', url: PREVIEW_URL });
    expect(again.request.body.rule.conditions.min_subtotal).toBe('0.03');
    again.flush(announcedPreview({ affected_count: 1 }));
    await microtasks();
    fixture.detectChanges();
    const write = http.expectOne({ method: 'POST', url: '/api/admin/v1/marketing/sales-rules' });
    expect(write.request.body.conditions.min_subtotal).toBe('0.03');
    expect(confirm).toHaveBeenCalledTimes(2);
    write.flush(
      { type: 'urn:gelyan:error:validation_failed', title: 'Unprocessable Entity', status: 422, errors: {} },
      { status: 422, statusText: 'Unprocessable Entity' },
    );
    await saving;
  });

  it('sends the token of the confirmed preview with the write (P14I-050)', async () => {
    const confirm = vi.fn(async () => true);
    const { http, fixture, comp } = await openDraft(confirm);
    comp.model.update((m) => ({ ...m, minSubtotal: '0.02' }));
    const saving = comp.save();
    await microtasks();
    http
      .expectOne({ method: 'POST', url: PREVIEW_URL })
      .flush(announcedPreview({ affected_count: 1, confirmation_token: 'jeton-vu' }));
    await microtasks();
    fixture.detectChanges();
    const write = http.expectOne({ method: 'POST', url: '/api/admin/v1/marketing/sales-rules' });
    expect(write.request.body.publication_token).toBe('jeton-vu');
    write.flush(
      { type: 'urn:gelyan:error:validation_failed', title: 'Unprocessable Entity', status: 422, errors: {} },
      { status: 422, statusText: 'Unprocessable Entity' },
    );
    await saving;
  });

  it('previews and asks again when the publication changed on the server (P14I-050)', async () => {
    const confirm = vi.fn(async () => true);
    const { http, fixture, comp } = await openDraft(confirm);
    comp.model.update((m) => ({ ...m, minSubtotal: '150' }));
    const saving = comp.save();
    await microtasks();
    // Conditional for 150 €: nothing to confirm, written with the token of that preview.
    http.expectOne({ method: 'POST', url: PREVIEW_URL }).flush(
      announcedPreview({
        classification: 'conditional',
        affected_count: 0,
        new_count: 0,
        needs_confirmation: false,
        confirmation_token: 'jeton-conditionnel',
      }),
    );
    await microtasks();
    fixture.detectChanges();
    const first = http.expectOne({ method: 'POST', url: '/api/admin/v1/marketing/sales-rules' });
    expect(first.request.body.publication_token).toBe('jeton-conditionnel');
    // A price rose meanwhile: the server would now announce it and refuses the write.
    first.flush(
      {
        type: 'urn:gelyan:error:sales_rule_publication_changed',
        title: 'Conflict',
        status: 409,
        code: 'sales_rule_publication_changed',
      },
      { status: 409, statusText: 'Conflict' },
    );
    await microtasks(10);
    expect(confirm).not.toHaveBeenCalled();
    http
      .expectOne({ method: 'POST', url: PREVIEW_URL })
      .flush(announcedPreview({ affected_count: 1, confirmation_token: 'jeton-annonce' }));
    await microtasks();
    fixture.detectChanges();
    expect(confirm).toHaveBeenCalledTimes(1);
    const second = http.expectOne({ method: 'POST', url: '/api/admin/v1/marketing/sales-rules' });
    expect(second.request.body.publication_token).toBe('jeton-annonce');
    second.flush(
      { type: 'urn:gelyan:error:validation_failed', title: 'Unprocessable Entity', status: 422, errors: {} },
      { status: 422, statusText: 'Unprocessable Entity' },
    );
    await saving;
  });

  it('stops after the publication kept changing on the server (P14I-050)', async () => {
    const confirm = vi.fn(async () => true);
    const { http, fixture, comp } = await openDraft(confirm);
    comp.model.update((m) => ({ ...m, minSubtotal: '0.02' }));
    const saving = comp.save();
    for (let round = 0; round < 3; round++) {
      await microtasks(10);
      http.expectOne({ method: 'POST', url: PREVIEW_URL }).flush(announcedPreview({ affected_count: 1 }));
      await microtasks(10);
      fixture.detectChanges();
      http.expectOne({ method: 'POST', url: '/api/admin/v1/marketing/sales-rules' }).flush(
        { type: 'urn:gelyan:error:sales_rule_publication_changed', title: 'Conflict', status: 409 },
        { status: 409, statusText: 'Conflict' },
      );
    }
    await saving;
    fixture.detectChanges();
    http.expectNone({ method: 'POST', url: PREVIEW_URL });
    const el = fixture.nativeElement as HTMLElement;
    expect(el.querySelector('[data-testid="rule-save-error"]')?.textContent).toContain(
      PUBLICATION_KEPT_CHANGING,
    );
  });

  it('writes nothing when a field becomes invalid while the scope is checked (P14I-051)', async () => {
    const confirm = vi.fn(async () => true);
    const { http, fixture, comp } = await openDraft(confirm);
    comp.model.update((m) => ({ ...m, minSubtotal: '150' }));
    fixture.detectChanges();
    const saving = comp.save();
    await microtasks();
    const first = http.expectOne({ method: 'POST', url: PREVIEW_URL });
    expect(first.request.body.rule.conditions.min_subtotal).toBe('150');
    const el = fixture.nativeElement as HTMLElement;
    const field = el.querySelector<HTMLInputElement>('[data-testid="cond-min-subtotal"]')!;
    field.value = '150xx';
    field.dispatchEvent(new Event('input'));
    fixture.detectChanges();
    first.flush(
      announcedPreview({ classification: 'conditional', affected_count: 0, new_count: 0, needs_confirmation: false }),
    );
    await saving;
    fixture.detectChanges();
    http.expectNone({ method: 'POST', url: PREVIEW_URL });
    http.expectNone({ method: 'POST', url: '/api/admin/v1/marketing/sales-rules' });
    expect(confirm).not.toHaveBeenCalled();
    expect(el.querySelector('[data-testid="rule-save-error"]')?.textContent).toContain(FIELDS_TO_FIX);
    expect(el.textContent).toContain(minSubtotalError('150xx')!);
  });

  it('writes nothing when a field becomes invalid during the confirmation (P14I-051)', async () => {
    let edit: () => void = () => undefined;
    const confirm = vi.fn(async () => {
      edit();
      return true;
    });
    const { http, fixture, comp } = await openDraft(confirm);
    comp.model.update((m) => ({ ...m, minSubtotal: '0.02' }));
    fixture.detectChanges();
    edit = () => {
      const el = fixture.nativeElement as HTMLElement;
      const field = el.querySelector<HTMLInputElement>('[data-testid="cond-min-subtotal"]')!;
      field.value = '0.02xx';
      field.dispatchEvent(new Event('input'));
      fixture.detectChanges();
    };
    const saving = comp.save();
    await microtasks();
    http.expectOne({ method: 'POST', url: PREVIEW_URL }).flush(announcedPreview({ affected_count: 1 }));
    await saving;
    fixture.detectChanges();
    expect(confirm).toHaveBeenCalledTimes(1);
    http.expectNone({ method: 'POST', url: PREVIEW_URL });
    http.expectNone({ method: 'POST', url: '/api/admin/v1/marketing/sales-rules' });
    const el = fixture.nativeElement as HTMLElement;
    expect(el.querySelector('[data-testid="rule-save-error"]')?.textContent).toContain(FIELDS_TO_FIX);
  });

  it('writes nothing when the scope cannot be checked', async () => {
    const confirm = vi.fn(async () => true);
    const { http, fixture, comp } = await openDraft(confirm);
    const saving = comp.save();
    await microtasks();
    http
      .expectOne({ method: 'POST', url: PREVIEW_URL })
      .flush({ type: 'urn:gelyan:error:internal', title: 'Error', status: 500 }, { status: 500, statusText: 'Error' });
    await saving;
    fixture.detectChanges();
    expect(confirm).not.toHaveBeenCalled();
    http.expectNone({ method: 'POST', url: '/api/admin/v1/marketing/sales-rules' });
    const el = fixture.nativeElement as HTMLElement;
    expect(el.querySelector('[data-testid="rule-save-error"]')?.textContent).toContain('portée');
  });
});

describe('New codes confirm the campaign they start (P14I-090)', () => {
  const RULE_URL = '/api/admin/v1/marketing/sales-rules/rule-1';
  const CODES_PREVIEW_URL = `${RULE_URL}/coupons/publication-preview`;
  const GENERATE_URL = `${RULE_URL}/coupons/generate`;

  /** The component with a saved rule whose codes are generated, without its other requests. */
  function openCodes(confirm: ReturnType<typeof vi.fn>) {
    TestBed.configureTestingModule({
      providers: [
        provideRouter([]),
        provideHttpClient(),
        provideHttpClientTesting(),
        { provide: AdminAuthService, useValue: mockAdminAuth('admin') },
        { provide: AdminScopeService, useValue: mockScope() },
        { provide: ConfirmActionService, useValue: { confirm } },
      ],
    });
    const comp = TestBed.createComponent(SalesRuleEditPageComponent).componentInstance as unknown as {
      ruleDetail: () => unknown;
      batchError: () => string | null;
      batchFeedback: () => string | null;
      generatingBatch: () => boolean;
      generateBatch: () => Promise<void>;
    };
    Object.defineProperty(comp, 'ruleDetail', {
      value: () => ({ id: 'rule-1', coupon_mode: 'generated' }),
    });
    return { http: TestBed.inject(HttpTestingController), comp };
  }

  const changed = {
    type: 'urn:gelyan:error:sales_rule_publication_changed',
    title: 'Conflict',
    status: 409,
  };

  it('generates nothing when the merchant declines', async () => {
    const confirm = vi.fn(async () => false);
    const { http, comp } = openCodes(confirm);
    const generating = comp.generateBatch();
    http.expectOne({ method: 'GET', url: CODES_PREVIEW_URL }).flush(announcedPreview());
    await generating;
    expect(confirm.mock.calls[0]).toEqual([
      expect.objectContaining({
        title: 'Lancer la réduction annoncée ?',
        message: expect.stringContaining('37 produits concernés'),
      }),
    ]);
    http.expectNone({ method: 'POST', url: GENERATE_URL });
    expect(comp.generatingBatch()).toBe(false);
  });

  it('adds codes to a running campaign without asking', async () => {
    const confirm = vi.fn(async () => true);
    const { http, comp } = openCodes(confirm);
    const generating = comp.generateBatch();
    http
      .expectOne({ method: 'GET', url: CODES_PREVIEW_URL })
      .flush(announcedPreview({ needs_confirmation: false, confirmation_token: 'jeton-vu' }));
    await microtasks();
    const write = http.expectOne({ method: 'POST', url: GENERATE_URL });
    expect(write.request.body.publication_token).toBe('jeton-vu');
    write.flush({ id: 'batch-1' });
    await generating;
    expect(confirm).not.toHaveBeenCalled();
    expect(comp.batchFeedback()).toContain('Génération');
  });

  it('asks again when what the codes start changed, then stops', async () => {
    const confirm = vi.fn(async () => true);
    const { http, comp } = openCodes(confirm);
    const generating = comp.generateBatch();
    for (let round = 0; round < 3; round++) {
      await microtasks(10);
      http.expectOne({ method: 'GET', url: CODES_PREVIEW_URL }).flush(announcedPreview());
      await microtasks(10);
      http
        .expectOne({ method: 'POST', url: GENERATE_URL })
        .flush(changed, { status: 409, statusText: 'Conflict' });
    }
    await generating;
    expect(confirm).toHaveBeenCalledTimes(3);
    http.expectNone({ method: 'GET', url: CODES_PREVIEW_URL });
    expect(comp.batchError()).toBe(BATCH_KEPT_CHANGING);
  });
});

describe('References tab follows the publication (P14I-016)', () => {
  afterEach(() => TestBed.inject(HttpTestingController).verify());

  it('reads the visible page again when the publication moves on, keeping the search', async () => {
    TestBed.configureTestingModule({ providers: [provideHttpClient(), provideHttpClientTesting()] });
    const http = TestBed.inject(HttpTestingController);
    const row = (status: string, reference: string | null) => ({
      product_id: 'p-1',
      product_name: 'Hoodie',
      sku: 'KPG-HOODIE-001',
      customer_group_id: GROUP_GUEST_ID,
      customer_group_name: 'Invités',
      destinations: ['FR'],
      status,
      reference_unit_price_display: reference,
      offered_unit_price_display: reference ? '71,92 €' : null,
    });
    const list = (status: string, reference: string | null) => ({
      items: [row(status, reference)],
      total: 1,
      page: 1,
      per_page: 25,
    });
    const url = '/api/admin/v1/marketing/sales-rules/rule-1/references';
    const fixture = TestBed.createComponent(SalesRuleReferencesComponent);
    fixture.componentRef.setInput('ruleId', 'rule-1');
    fixture.componentRef.setInput('revision', 'warming|0|37');
    fixture.detectChanges();
    http.expectOne((req) => req.url === url).flush(list('warming', null));
    await fixture.whenStable();
    fixture.detectChanges();

    const el = fixture.nativeElement as HTMLElement;
    const search = el.querySelector<HTMLInputElement>('[data-testid="rule-references-search"]')!;
    search.value = 'hoodie';
    search.dispatchEvent(new Event('input'));
    fixture.detectChanges();
    const searched = http.expectOne((req) => req.url === url);
    expect(searched.request.params.get('q')).toBe('hoodie');
    searched.flush(list('warming', null));
    await fixture.whenStable();
    fixture.detectChanges();
    expect(el.querySelector('[data-testid="rule-reference-row"]')?.textContent).not.toContain('89,90');

    // Same rule, same search: only the publication moved on.
    fixture.componentRef.setInput('revision', 'ready|37|37');
    fixture.detectChanges();
    const reread = http.expectOne((req) => req.url === url);
    expect(reread.request.params.get('q')).toBe('hoodie');
    expect(reread.request.params.get('page')).toBe('1');
    reread.flush(list('ready', '89,90 €'));
    await fixture.whenStable();
    fixture.detectChanges();
    expect(el.querySelector('[data-testid="rule-reference-row"]')?.textContent).toContain('89,90 €');
    expect(search.value).toBe('hoodie');

    // An unchanged revision reads nothing.
    fixture.componentRef.setInput('revision', 'ready|37|37');
    fixture.detectChanges();
    http.expectNone((req) => req.url === url);
  });

  it('names Northern Ireland, never by its code (P14I-053)', async () => {
    TestBed.configureTestingModule({ providers: [provideHttpClient(), provideHttpClientTesting()] });
    const http = TestBed.inject(HttpTestingController);
    const url = '/api/admin/v1/marketing/sales-rules/rule-1/references';
    const fixture = TestBed.createComponent(SalesRuleReferencesComponent);
    fixture.componentRef.setInput('ruleId', 'rule-1');
    fixture.componentRef.setInput('revision', 'ready|1|1');
    fixture.detectChanges();
    http.expectOne((req) => req.url === url).flush({
      items: [
        {
          product_id: 'p-1',
          product_name: 'Hoodie',
          sku: 'KPG-HOODIE-001',
          customer_group_id: GROUP_GUEST_ID,
          customer_group_name: 'Invités',
          destinations: ['BE', 'DE', 'XI'],
          status: 'ready',
          reference_unit_price_display: '89,90 €',
          offered_unit_price_display: '71,92 €',
        },
      ],
      total: 1,
      page: 1,
      per_page: 25,
    });
    await fixture.whenStable();
    fixture.detectChanges();
    const text = (fixture.nativeElement as HTMLElement).querySelector(
      '[data-testid="rule-reference-row"]',
    )?.textContent;
    expect(text).toContain('Belgique, Allemagne, Irlande du Nord');
    expect(text).not.toContain('XI');
  });
});
