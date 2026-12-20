import { provideHttpClient } from '@angular/common/http';
import {
  HttpTestingController,
  type TestRequest,
  provideHttpClientTesting,
} from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { MAT_DIALOG_DEFAULT_OPTIONS, MatDialog, MatDialogConfig } from '@angular/material/dialog';
import { provideRouter } from '@angular/router';
import {
  type AdminLabelCapabilityDto,
  type AdminOrderDetailDto,
  type AdminShipmentDetailDto,
  type AdminShipmentLabelDto,
  type AdminShipmentTrackDto,
  type PickupPointSnapshotDto,
} from '@gelyan/sdk-angular';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { OrderShipmentsSectionComponent } from './order-shipments-section.component';

/** Public surface used by the tests (protected members are reached through this view). */
interface SectionApi {
  transitionsOf(status: string): readonly string[];
  transitionLabel(target: string): string;
  transition(shipment: unknown, target: 'shipped' | 'canceled' | 'in_transit' | 'delivered' | 'returned'): Promise<void>;
  canEditTracks(shipment: { status: string }): boolean;
}

function apiOf(fixture: { componentInstance: OrderShipmentsSectionComponent }): SectionApi {
  return fixture.componentInstance as unknown as SectionApi;
}

function makeOrder(overrides: Partial<AdminOrderDetailDto> = {}): AdminOrderDetailDto {
  return {
    id: 'order-1',
    order_number: 'ORD-2026-000042',
    order_status: 'confirmed',
    payment_status: 'paid',
    fulfillment_status: 'unfulfilled',
    shipping_carrier_code: 'colissimo',
    items: [
      {
        id: 'oi-1',
        product_name: 'Hoodie Essentiel',
        sku: 'KPG-HOODIE-001',
        product_type: 'simple',
        qty_ordered: '2',
        qty_canceled: '0',
        qty_shipped: '0',
        qty_invoiced: '2',
        qty_refunded: '0',
        qty_shippable: '2',
      },
      {
        id: 'oi-2',
        product_name: 'E-book guide',
        sku: 'KPG-EBOOK-001',
        product_type: 'virtual',
        qty_ordered: '1',
        qty_canceled: '0',
        qty_shipped: '0',
        qty_invoiced: '1',
        qty_refunded: '0',
        qty_shippable: '0',
      },
    ],
    ...overrides,
  } as unknown as AdminOrderDetailDto;
}

const TRACK: AdminShipmentTrackDto = {
  id: 'trk-1',
  shipment_id: 'shp-1',
  carrier_code: 'colissimo',
  tracking_number: 'FR123456789',
  tracking_url: null,
  source_label_id: null,
  created_at: '2026-06-01T10:00:00Z',
};

function track(overrides: Partial<AdminShipmentTrackDto> = {}): AdminShipmentTrackDto {
  return { ...TRACK, ...overrides };
}

const PICKUP_SNAPSHOT: PickupPointSnapshotDto = {
  carrier_code: 'mondial_relay',
  method_code: 'relay',
  schema: 1,
  point_id: 'P-123',
  name: 'Tabac du Coin',
  street_lines: ['5 avenue de la République'],
  postcode: '75011',
  city: 'Paris',
  country_code: 'FR',
  opening_hours: [],
  is_unverified: false,
  selected_at: '2026-06-01T09:00:00Z',
  selected_at_display: '1 juin 2026',
  checked_at: '2026-06-01T09:01:00Z',
  checked_at_display: '1 juin 2026',
};

/** Ready label capability: an admin may request a label and the carrier publishes cancellation. */
function capability(overrides: Partial<AdminLabelCapabilityDto> = {}): AdminLabelCapabilityDto {
  return {
    supported: true,
    ready: true,
    status: 'ready',
    message: 'Identifiants et adresse d’expédition configurés : l’étiquette peut être générée.',
    format: 'a4',
    credentials_present: true,
    sender_configured: true,
    product_code_configured: true,
    demo: false,
    supports_cancellation: true,
    can_generate: true,
    generate_blocked_reason: null,
    ...overrides,
  };
}

function shipmentLabel(overrides: Partial<AdminShipmentLabelDto> = {}): AdminShipmentLabelDto {
  return {
    id: 'lbl-1',
    shipment_id: 'shp-1',
    carrier_code: 'mondial_relay',
    status: 'requested',
    weight_grams: 1200,
    carrier_reference: 'MR-REF-0001',
    parcel_number: null,
    label_format: null,
    failure_category: null,
    failure_message: null,
    attempts: 0,
    attempt_started_at: null,
    attempt_finished_at: null,
    attempt_version: '0:0:0',
    requested_by_admin_id: 'admin-1',
    requested_by_admin_name: 'Ada Lovelace',
    operator_retry_at: null,
    operator_retry_by_admin_id: null,
    operator_retry_by_admin_name: null,
    operator_retry_reason: null,
    voided_at: null,
    voided_by_admin_id: null,
    voided_by_admin_name: null,
    void_mode: null,
    void_reason: null,
    created_at: '2026-06-01T10:00:00Z',
    updated_at: '2026-06-01T10:00:00Z',
    file_deleted_at: null,
    file_available: false,
    job_status: 'pending',
    job_attempts: 1,
    portal_url: null,
    retry_allowed: false,
    void_allowed: false,
    download_allowed: false,
    ...overrides,
  };
}

function makeShipment(overrides: Partial<AdminShipmentDetailDto> = {}): AdminShipmentDetailDto {
  return {
    id: 'shp-1',
    shipment_number: 'SHP-2026-000001',
    order_id: 'order-1',
    legal_entity_id: 'le-1',
    status: 'created',
    carrier_code: 'colissimo',
    method_code: 'home',
    source_code: 'default',
    created_at: '2026-06-01T10:00:00Z',
    updated_at: '2026-06-01T10:00:00Z',
    shipping_address_snapshot: {},
    label_capability: capability(),
    label_recipient: {
      masked: false,
      name: 'Alice Martin',
      street_lines: ['12 rue des Lilas'],
      postcode: '75011',
      city: 'Paris',
      country_code: 'FR',
      phone: '+33612345678',
      email: 'alice@example.invalid',
      pickup_point: null,
    },
    labels: [],
    pickup_point_snapshot: null,
    suggested_label_weight_grams: 1200,
    items: [
      {
        id: 'si-1',
        shipment_id: 'shp-1',
        order_item_id: 'oi-1',
        product_name: 'Hoodie Essentiel',
        sku: 'KPG-HOODIE-001',
        qty: '1',
      },
    ],
    tracks: [TRACK],
    ...overrides,
  } as AdminShipmentDetailDto;
}

const shipmentsOf = (...shipments: AdminShipmentDetailDto[]) => ({ items: shipments });

/** Text of every open dialog overlay, so masked data is checked on what is really rendered. */
function dialogText(): string {
  return Array.from(
    document.querySelectorAll<HTMLElement>('mat-dialog-container, [role="dialog"]'),
  )
    .map((element) => element.textContent ?? '')
    .join(' ');
}

describe('OrderShipmentsSectionComponent', () => {
  let http: HttpTestingController;

  beforeEach(() => {
    TestBed.configureTestingModule({
      imports: [OrderShipmentsSectionComponent],
      providers: [
        provideHttpClient(),
        provideHttpClientTesting(),
        provideRouter([]),
        {
          provide: MAT_DIALOG_DEFAULT_OPTIONS,
          useValue: { ...new MatDialogConfig(), enterAnimationDuration: 0, exitAnimationDuration: 0 },
        },
      ],
    });
    http = TestBed.inject(HttpTestingController);
  });

  afterEach(() => {
    http.verify();
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  async function create(
    order: AdminOrderDetailDto,
    shipments: { items: AdminShipmentDetailDto[] } = shipmentsOf(makeShipment()),
  ) {
    const fixture = TestBed.createComponent(OrderShipmentsSectionComponent);
    fixture.componentRef.setInput('orderId', order.id);
    fixture.componentRef.setInput('order', order);
    fixture.detectChanges();
    const req = http.expectOne((r) => r.url === '/api/admin/v1/orders/order-1/shipments');
    req.flush(shipments);
    await new Promise((resolve) => setTimeout(resolve, 0));
    TestBed.tick();
    fixture.detectChanges();
    return fixture;
  }

  async function settle(fixture: { detectChanges(): void; whenStable(): Promise<boolean> }): Promise<void> {
    await fixture.whenStable();
    TestBed.tick();
    fixture.detectChanges();
  }

  async function openDialogFrom(
    fixture: { detectChanges(): void; nativeElement: unknown },
    testId: string,
  ) {
    const button = fixtureElement(fixture).querySelector<HTMLButtonElement>(`[data-testid="${testId}"]`);
    expect(button, testId).not.toBeNull();
    button!.click();
    fixture.detectChanges();
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.detectChanges();
    return TestBed.inject(MatDialog).openDialogs.at(-1)!;
  }

  function fixtureElement(fixture: { nativeElement: unknown }): HTMLElement {
    return fixture.nativeElement as HTMLElement;
  }

  /** Escape from the body reaches the CDK overlay keyboard dispatcher (same as a browser). */
  function pressEscape(): void {
    document.body.dispatchEvent(
      new KeyboardEvent('keydown', { key: 'Escape', keyCode: 27, bubbles: true, cancelable: true }),
    );
  }

  it('lists shipments with French status badge and tracking number', async () => {
    const fixture = await create(makeOrder());
    const text = fixture.nativeElement.textContent as string;
    expect(text).toContain('SHP-2026-000001');
    expect(text).toContain('FR123456789');
    expect(text).toContain('Créée');
    expect(text).toContain('Colissimo');
    expect(text).not.toContain('colissimo');
    expect(text).not.toContain('created');
    fixture.destroy();
  });

  it('offers « Nouvelle expédition » only when physical quantities remain on a paid confirmed order', async () => {
    const fixture = await create(makeOrder());
    expect(fixture.nativeElement.querySelector('[data-testid="new-shipment-button"]')).not.toBeNull();
    fixture.destroy();

    const allShipped = await create(
      makeOrder({
        fulfillment_status: 'shipped',
        items: [
          {
            id: 'oi-1',
            product_name: 'Hoodie',
            sku: 'KPG-HOODIE-001',
            product_type: 'simple',
            qty_ordered: '2',
            qty_canceled: '0',
            qty_shipped: '2',
            qty_invoiced: '2',
            qty_refunded: '0',
            qty_shippable: '0',
          },
        ],
      } as Partial<AdminOrderDetailDto>),
    );
    expect(allShipped.nativeElement.querySelector('[data-testid="new-shipment-button"]')).toBeNull();
    allShipped.destroy();
  });

  it('hides shipment creation for a fully refunded order and after all reservations are released', async () => {
    const refunded = await create(makeOrder({ payment_status: 'refunded' }));
    expect(refunded.nativeElement.querySelector('[data-testid="new-shipment-button"]')).toBeNull();
    refunded.destroy();

    const paid = makeOrder();
    const released = await create(makeOrder({
      payment_status: 'partially_refunded',
      items: [{ ...paid.items[0], qty_refunded: '2', qty_shippable: '0' }],
    }));
    expect(released.nativeElement.querySelector('[data-testid="new-shipment-button"]')).toBeNull();
    released.destroy();
  });

  it('shows transition buttons per status and posts the transition', async () => {
    const fixture = await create(makeOrder());
    const component = apiOf(fixture);
    expect(component.transitionsOf('created')).toEqual(['shipped', 'delivered', 'canceled']);
    expect(component.transitionsOf('shipped')).toEqual(['in_transit', 'delivered', 'returned']);
    expect(component.transitionsOf('in_transit')).toEqual(['delivered', 'returned']);
    expect(component.transitionsOf('delivered')).toEqual(['returned']);
    expect(component.transitionsOf('canceled')).toEqual([]);
    expect(component.transitionsOf('returned')).toEqual([]);
    expect(component.transitionLabel('delivered')).toBe('Marquer livrée');

    const pending = component.transition(makeShipment(), 'shipped');
    const req = http.expectOne(
      (r) => r.url === '/api/admin/v1/shipments/shp-1/transition' && r.method === 'POST',
    );
    expect(req.request.body).toEqual({ status: 'shipped' });
    req.flush(makeShipment({ status: 'shipped' }));
    await new Promise((resolve) => setTimeout(resolve, 0));
    http
      .expectOne((r) => r.url === '/api/admin/v1/orders/order-1/shipments')
      .flush(shipmentsOf(makeShipment({ status: 'shipped' })));
    await pending;
    fixture.destroy();
  });

  it('asks for confirmation before canceling a shipment', async () => {
    const fixture = await create(makeOrder());
    const dialog = TestBed.inject(MatDialog);
    const pending = apiOf(fixture).transition(makeShipment(), 'canceled');
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(dialog.openDialogs.length).toBe(1);
    dialog.openDialogs[0].close({ confirmed: false });
    await pending;
    http.expectNone((r) => r.url.includes('/transition'));
    fixture.destroy();
  });

  it('only allows tracking edits before delivery', async () => {
    const fixture = await create(makeOrder());
    const component = apiOf(fixture);
    expect(component.canEditTracks(makeShipment())).toBe(true);
    expect(component.canEditTracks({ status: 'shipped' })).toBe(true);
    expect(component.canEditTracks({ status: 'in_transit' })).toBe(true);
    expect(component.canEditTracks({ status: 'delivered' })).toBe(false);
    expect(component.canEditTracks({ status: 'returned' })).toBe(false);
    expect(component.canEditTracks({ status: 'canceled' })).toBe(false);
    fixture.destroy();
  });

  // --------------------------------------------------------------------------
  // P1.4h — carrier shipping labels
  // --------------------------------------------------------------------------

  describe('label generation visibility', () => {
    it('offers « Générer l’étiquette » when the carrier is ready and the admin may manage labels', async () => {
      const fixture = await create(makeOrder(), shipmentsOf(makeShipment()));
      const root = fixtureElement(fixture);
      const panel = root.querySelector('[data-testid="shipment-label-panel"]');
      expect(panel).not.toBeNull();
      expect(root.querySelector('[data-testid="generate-label-button"]')?.textContent).toContain(
        "Générer l'étiquette",
      );
      expect(root.querySelector('[data-testid="label-blocked-reason"]')).toBeNull();
      expect(root.querySelector('[data-testid="no-shipment-label"]')?.textContent).toContain(
        'Aucune étiquette',
      );
      fixture.destroy();
    });

    it('shows no button and the French role explanation for an operator (read-only labels)', async () => {
      const created = shipmentLabel({
        status: 'created',
        job_status: 'completed',
        parcel_number: 'MR-554433',
        label_format: 'a4',
        file_available: true,
        download_allowed: false,
        void_allowed: false,
        retry_allowed: false,
      });
      const roleReason =
        'Votre rôle ne permet pas de générer une étiquette (permission « Expéditions — étiquettes » requise).';
      const fixture = await create(
        makeOrder(),
        shipmentsOf(
          makeShipment({
            labels: [created],
            label_capability: capability({
              can_generate: false,
              generate_blocked_reason: roleReason,
            }),
          }),
        ),
      );
      const root = fixtureElement(fixture);
      expect(root.querySelector('[data-testid="generate-label-button"]')).toBeNull();
      expect(root.querySelector('[data-testid="label-blocked-reason"]')?.textContent).toContain(
        roleReason,
      );
      // Labels stay readable, without any mutation or download control.
      expect(root.querySelector('[data-testid="label-parcel-number"]')?.textContent).toContain(
        'MR-554433',
      );
      expect(root.querySelector('[data-testid="label-download-button"]')).toBeNull();
      expect(root.querySelector('[data-testid="label-void-button"]')).toBeNull();
      expect(root.querySelector('[data-testid="label-retry-button"]')).toBeNull();
      fixture.destroy();
    });

    it('explains missing credentials in French instead of showing the button', async () => {
      const message =
        'Identifiants d’étiquette absents : renseignez les variables d’environnement du serveur.';
      const fixture = await create(
        makeOrder(),
        shipmentsOf(
          makeShipment({
            label_capability: capability({
              ready: false,
              status: 'missing_credentials',
              credentials_present: false,
              can_generate: false,
              message,
              generate_blocked_reason: message,
            }),
          }),
        ),
      );
      const root = fixtureElement(fixture);
      expect(root.querySelector('[data-testid="generate-label-button"]')).toBeNull();
      expect(root.querySelector('[data-testid="label-blocked-reason"]')?.textContent).toContain(
        message,
      );
      expect(root.textContent).not.toContain('missing_credentials');
      fixture.destroy();
    });

    it('renders no label UI at all when the carrier does not support labels', async () => {
      const message = 'Ce transporteur ne prend pas en charge les étiquettes.';
      const fixture = await create(
        makeOrder(),
        shipmentsOf(
          makeShipment({
            label_capability: capability({
              supported: false,
              ready: false,
              status: 'not_supported',
              can_generate: false,
              message,
              generate_blocked_reason: message,
            }),
          }),
        ),
      );
      const root = fixtureElement(fixture);
      expect(root.querySelector('[data-testid="shipment-label-panel"]')).toBeNull();
      expect(root.querySelector('[data-testid="generate-label-button"]')).toBeNull();
      expect(root.textContent).not.toContain('Étiquettes');
      fixture.destroy();
    });
  });

  it('shows an uncertain label with its reference, portal link, retry and void actions', async () => {
    const uncertain = shipmentLabel({
      status: 'uncertain',
      job_status: 'completed',
      carrier_reference: 'MR-UNCERTAIN-42',
      portal_url: 'https://portal.mondialrelay.example/suivi',
      retry_allowed: true,
      void_allowed: true,
      attempts: 1,
      attempt_started_at: '2026-06-01T10:00:00Z',
      attempt_version: '1:1:1780308000000000000',
    });
    const fixture = await create(
      makeOrder(),
      shipmentsOf(
        makeShipment({
          carrier_code: 'mondial_relay',
          label_capability: capability({ supports_cancellation: false, can_generate: false, generate_blocked_reason: 'Une étiquette est déjà demandée, créée ou incertaine pour cette expédition.' }),
          labels: [uncertain],
        }),
      ),
    );
    const root = fixtureElement(fixture);
    expect(root.querySelector('[data-testid="label-status-badge"]')?.textContent).toContain(
      'Incertaine',
    );
    expect(root.querySelector('[data-testid="label-carrier-reference"]')?.textContent).toContain(
      'MR-UNCERTAIN-42',
    );
    expect(root.querySelector('[data-testid="label-uncertain-note"]')?.textContent).toContain(
      'Gelyan ne relance jamais une étiquette incertaine automatiquement',
    );
    const link = root.querySelector<HTMLAnchorElement>('a[data-testid="label-portal-link"]');
    expect(link).not.toBeNull();
    expect(link!.getAttribute('href')).toBe('https://portal.mondialrelay.example/suivi');
    expect(link!.getAttribute('target')).toBe('_blank');
    expect(link!.getAttribute('rel')).toBe('noopener noreferrer');
    expect(root.querySelector('[data-testid="label-retry-button"]')?.textContent).toContain(
      'Relancer quand même',
    );
    expect(root.querySelector('[data-testid="label-void-button"]')?.textContent).toContain(
      "Annuler l'étiquette",
    );
    expect(root.querySelector('[data-testid="generate-label-button"]')).toBeNull();
    expect(root.textContent).not.toContain('uncertain');

    // The retry dialog opens on the label and explains the risk of a second parcel.
    const retryDialog = await openDialogFrom(fixture, 'label-retry-button');
    expect(retryDialog).toBeDefined();
    const retryData = (retryDialog.componentInstance as unknown as { data: { attemptVersion: string } })
      .data;
    expect(retryData.attemptVersion).toBe('1:1:1780308000000000000');
    const retryText = dialogText();
    expect(retryText).toContain("Gelyan ne relance jamais une étiquette incertaine automatiquement");
    expect(retryText).toContain('peut créer un second colis');
    retryDialog.close(undefined);
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.detectChanges();

    // Voiding an uncertain label always goes through the carrier portal mode.
    const voidDialog = await openDialogFrom(fixture, 'label-void-button');
    const voidData = (
      voidDialog.componentInstance as unknown as { data: { mode: string; attemptVersion: string } }
    ).data;
    expect(voidData.mode).toBe('portal');
    expect(voidData.attemptVersion).toBe('1:1:1780308000000000000');
    expect(dialogText()).toContain('portail');
    voidDialog.close(undefined);
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.destroy();
  });

  it('sends the displayed attempt version and keeps the label when a stale confirmation is refused (P14H-016)', async () => {
    const version = '1:1:1780308000000000000';
    const uncertain = shipmentLabel({
      status: 'uncertain',
      job_status: 'completed',
      carrier_reference: 'MR-UNCERTAIN-42',
      portal_url: 'https://portal.mondialrelay.example/suivi',
      retry_allowed: true,
      void_allowed: true,
      attempts: 1,
      attempt_started_at: '2026-06-01T10:00:00Z',
      attempt_version: version,
    });
    const shipments = shipmentsOf(
      makeShipment({
        carrier_code: 'mondial_relay',
        label_capability: capability({
          supports_cancellation: false,
          can_generate: false,
          generate_blocked_reason:
            'Une étiquette est déjà demandée, créée ou incertaine pour cette expédition.',
        }),
        labels: [uncertain],
      }),
    );
    const fixture = await create(makeOrder(), shipments);
    const root = fixtureElement(fixture);
    expect(root.querySelectorAll('[data-testid="shipment-label"]')).toHaveLength(1);

    // Retry dialog: echoes the displayed version; a stale 409 keeps the dialog and the label row.
    const retryDialog = await openDialogFrom(fixture, 'label-retry-button');
    document.querySelector<HTMLInputElement>('[data-testid="label-retry-confirm"] input')!.click();
    await new Promise((resolve) => setTimeout(resolve, 0));
    TestBed.tick();
    const retrySubmit = document.querySelector<HTMLButtonElement>(
      '[data-testid="label-retry-submit"]',
    )!;
    expect(retrySubmit.disabled).toBe(false);
    retrySubmit.click();
    fixture.detectChanges();
    const retryPost = http.expectOne((r) => r.url === '/api/admin/v1/shipment-labels/lbl-1/retry');
    expect(retryPost.request.body).toEqual({
      attempt_version: version,
      confirm: true,
      reason: null,
    });
    retryPost.flush(
      { type: 'urn:gelyan:error:label_retry_not_allowed', title: 'Conflict' },
      { status: 409, statusText: 'Conflict' },
    );
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.detectChanges();
    expect(document.querySelector('[data-testid="label-retry-error"]')?.textContent).toContain(
      'Rechargez la page et confirmez à nouveau la relance.',
    );
    http.expectOne((r) => r.url === '/api/admin/v1/orders/order-1/shipments').flush(shipments);
    await settle(fixture);
    expect(root.querySelectorAll('[data-testid="shipment-label"]')).toHaveLength(1);
    expect(root.querySelector('[data-testid="label-status-badge"]')?.textContent).toContain(
      'Incertaine',
    );
    retryDialog.close(undefined);
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.detectChanges();

    // Void dialog: same displayed version; a stale 409 keeps the dialog and the label row.
    const voidDialog = await openDialogFrom(fixture, 'label-void-button');
    document.querySelector<HTMLInputElement>('[data-testid="label-void-confirm"] input')!.click();
    await new Promise((resolve) => setTimeout(resolve, 0));
    TestBed.tick();
    const voidSubmit = document.querySelector<HTMLButtonElement>(
      '[data-testid="label-void-submit"]',
    )!;
    expect(voidSubmit.disabled).toBe(false);
    voidSubmit.click();
    fixture.detectChanges();
    const voidPost = http.expectOne((r) => r.url === '/api/admin/v1/shipment-labels/lbl-1/void');
    expect(voidPost.request.body).toEqual({
      attempt_version: version,
      mode: 'portal',
      confirm: true,
      reason: null,
    });
    voidPost.flush(
      { type: 'urn:gelyan:error:label_void_not_allowed', title: 'Conflict' },
      { status: 409, statusText: 'Conflict' },
    );
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.detectChanges();
    expect(document.querySelector('[data-testid="label-void-error"]')?.textContent).toContain(
      'Rechargez la page et confirmez à nouveau l’annulation.',
    );
    http.expectOne((r) => r.url === '/api/admin/v1/orders/order-1/shipments').flush(shipments);
    await settle(fixture);
    expect(root.querySelectorAll('[data-testid="shipment-label"]')).toHaveLength(1);
    voidDialog.close(undefined);
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.destroy();
  });

  it('downloads a created label PDF and announces it in the live region', async () => {
    const createUrl = vi.spyOn(URL, 'createObjectURL').mockReturnValue('blob:label-pdf');
    vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => {});
    const click = vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => {});
    const created = shipmentLabel({
      status: 'created',
      job_status: 'completed',
      parcel_number: 'MR-998877',
      label_format: '10x15',
      carrier_reference: 'MR-REF-9',
      file_available: true,
      download_allowed: true,
      void_allowed: true,
      attempts: 1,
      attempt_started_at: '2026-06-01T10:00:00Z',
      attempt_finished_at: '2026-06-01T10:01:00Z',
    });
    const fixture = await create(
      makeOrder(),
      shipmentsOf(
        makeShipment({
          carrier_code: 'mondial_relay',
          label_capability: capability({ can_generate: false, generate_blocked_reason: 'Une étiquette est déjà demandée, créée ou incertaine pour cette expédition.' }),
          labels: [created],
          tracks: [
            TRACK,
            {
              id: 'trk-label',
              shipment_id: 'shp-1',
              carrier_code: 'mondial_relay',
              tracking_number: 'MR-998877',
              tracking_url: 'https://tracking.example.test/MR-998877',
              source_label_id: 'lbl-1',
              created_at: '2026-06-01T10:05:00Z',
            },
          ],
        }),
      ),
    );
    const root = fixtureElement(fixture);
    expect(root.querySelector('[data-testid="label-status-badge"]')?.textContent).toContain('Créée');
    expect(root.querySelector('[data-testid="label-parcel-number"]')?.textContent).toContain(
      'MR-998877',
    );
    expect(root.textContent).toContain('10 × 15 cm');
    expect(root.textContent).toContain('MR-REF-9');
    expect(root.textContent).toContain('Ada Lovelace');
    expect(root.querySelector('[data-testid="label-attempt-audit"]')?.textContent).toContain(
      'du 1 juin 2026 à 12:00 au 1 juin 2026 à 12:01',
    );
    expect(root.querySelector('[data-testid="label-tracking-note"]')?.textContent).toContain(
      'numéros de suivi',
    );
    const link = root.querySelector<HTMLAnchorElement>('a[data-testid="label-tracking-link"]');
    expect(link?.getAttribute('href')).toBe('https://tracking.example.test/MR-998877');
    expect(link?.getAttribute('target')).toBe('_blank');
    expect(link?.getAttribute('rel')).toBe('noopener noreferrer');
    expect(link?.textContent).toContain('MR-998877');
    expect(root.querySelector('[data-testid="label-file-deleted"]')).toBeNull();

    const download = root.querySelector<HTMLButtonElement>('[data-testid="label-download-button"]');
    expect(download?.textContent).toContain("Télécharger l'étiquette");
    download!.click();
    fixture.detectChanges();
    const request = http.expectOne('/api/admin/v1/shipment-labels/lbl-1/file');
    expect(request.request.method).toBe('GET');
    expect(request.request.responseType).toBe('blob');
    request.flush(new Blob(['%PDF-1.7'], { type: 'application/pdf' }));
    await new Promise((resolve) => setTimeout(resolve, 0));
    await settle(fixture);
    expect(createUrl).toHaveBeenCalledOnce();
    expect((click.mock.contexts[0] as HTMLAnchorElement).download).toBe('etiquette-MR-998877.pdf');
    expect(
      root.querySelector('[data-testid="shipment-live-region"]')?.textContent,
    ).toContain('Étiquette téléchargée');
    fixture.destroy();
  });

  it('flags demo mode with the carrier readiness message, in the panel and in the dialog', async () => {
    const demoMessage =
      'Mode démo : une étiquette synthétique « DÉMO » est produite localement, sans appel au transporteur.';
    const fixture = await create(
      makeOrder(),
      shipmentsOf(
        makeShipment({
          label_capability: capability({ status: 'demo', demo: true, message: demoMessage }),
        }),
      ),
    );
    const root = fixtureElement(fixture);
    expect(root.querySelector('[data-testid="label-demo-note"]')?.textContent).toContain(
      'sans appel au transporteur',
    );
    expect(root.querySelector('[data-testid="generate-label-button"]')).not.toBeNull();
    const dialog = await openDialogFrom(fixture, 'generate-label-button');
    expect(dialogText()).toContain('étiquette synthétique « DÉMO »');
    dialog.close(undefined);
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.destroy();
  });

  it('parses a 409 problem body received as a Blob and refreshes on a deleted label file', async () => {
    const created = shipmentLabel({
      status: 'created',
      job_status: 'completed',
      parcel_number: 'MR-1',
      label_format: 'a4',
      file_available: true,
      download_allowed: true,
    });
    const fixture = await create(makeOrder(), shipmentsOf(makeShipment({ labels: [created] })));
    const root = fixtureElement(fixture);
    root.querySelector<HTMLButtonElement>('[data-testid="label-download-button"]')!.click();
    fixture.detectChanges();
    const request = http.expectOne('/api/admin/v1/shipment-labels/lbl-1/file');
    request.flush(
      new Blob([JSON.stringify({ type: 'urn:gelyan:error:label_file_deleted', title: 'Deleted' })], {
        type: 'application/problem+json',
      }),
      { status: 409, statusText: 'Conflict' },
    );
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.detectChanges();
    expect(root.querySelector('[data-testid="label-download-error"]')?.textContent).toContain(
      'supprimé',
    );
    // A deleted file is a state change: the section reloads the shipment.
    http
      .expectOne((r) => r.url === '/api/admin/v1/orders/order-1/shipments')
      .flush(
        shipmentsOf(
          makeShipment({
            labels: [
              shipmentLabel({
                ...created,
                file_available: false,
                download_allowed: false,
                file_deleted_at: '2026-06-02T10:00:00Z',
              }),
            ],
          }),
        ),
      );
    await settle(fixture);
    expect(root.querySelector('[data-testid="label-file-deleted"]')?.textContent).toContain(
      'Fichier supprimé (conservation, effacement ou annulation)',
    );
    expect(root.querySelector('[data-testid="label-download-button"]')).toBeNull();
    fixture.destroy();
  });

  it('shows the deleted-file note without a download button when the file is already gone', async () => {
    const fixture = await create(
      makeOrder(),
      shipmentsOf(
        makeShipment({
          labels: [
            shipmentLabel({
              status: 'created',
              parcel_number: 'MR-2',
              label_format: 'a4',
              file_available: false,
              download_allowed: false,
              file_deleted_at: '2026-06-02T10:00:00Z',
              job_status: 'completed',
            }),
          ],
        }),
      ),
    );
    const root = fixtureElement(fixture);
    expect(root.querySelector('[data-testid="label-file-deleted"]')?.textContent).toContain(
      '2 juin 2026',
    );
    expect(root.querySelector('[data-testid="label-download-button"]')).toBeNull();
    fixture.destroy();
  });

  it('shows the French failure reason of a failed label and makes generation available again', async () => {
    const failed = shipmentLabel({
      status: 'failed',
      job_status: 'dead',
      failure_category: 'weight_above_limit',
      failure_message: 'Le poids du colis dépasse la limite du transporteur.',
      retry_allowed: false,
      void_allowed: false,
    });
    const fixture = await create(
      makeOrder(),
      shipmentsOf(
        makeShipment({
          labels: [failed],
          label_capability: capability({ can_generate: true }),
        }),
      ),
    );
    const root = fixtureElement(fixture);
    expect(root.querySelector('[data-testid="label-status-badge"]')?.textContent).toContain('Échec');
    expect(root.querySelector('[data-testid="label-failure-message"]')?.textContent).toContain(
      'Le poids du colis dépasse la limite du transporteur.',
    );
    expect(root.textContent).not.toContain('weight_above_limit');
    // A failed label released the active slot: the main generate button is back.
    expect(root.querySelector('[data-testid="generate-label-button"]')).not.toBeNull();
    expect(root.querySelector('[data-testid="label-download-button"]')).toBeNull();
    expect(root.querySelector('[data-testid="label-void-button"]')).toBeNull();
    fixture.destroy();
  });

  it('shows the void date, operator and reason of a voided label in French', async () => {
    const voided = shipmentLabel({
      status: 'voided',
      job_status: 'completed',
      carrier_reference: 'MR-REF-V',
      parcel_number: 'MR-3',
      void_mode: 'portal',
      voided_at: '2026-06-02T09:30:00Z',
      voided_by_admin_name: 'Ada Lovelace',
      void_reason: 'Colis annulé sur le portail',
      file_deleted_at: '2026-06-02T09:30:00Z',
      job_attempts: 1,
    });
    const fixture = await create(
      makeOrder(),
      shipmentsOf(
        makeShipment({
          labels: [voided],
          label_capability: capability({ can_generate: true }),
        }),
      ),
    );
    const root = fixtureElement(fixture);
    expect(root.querySelector('[data-testid="label-status-badge"]')?.textContent).toContain(
      'Annulée',
    );
    const audit = root.querySelector('[data-testid="label-void-audit"]')?.textContent ?? '';
    expect(audit).toContain('Annulée sur le portail du transporteur');
    expect(audit).toContain('2 juin 2026');
    expect(audit).toContain('Ada Lovelace');
    expect(audit).toContain('Motif : Colis annulé sur le portail');
    expect(root.textContent).not.toContain('portal');
    expect(root.querySelector('[data-testid="label-void-button"]')).toBeNull();
    expect(root.querySelector('[data-testid="generate-label-button"]')).not.toBeNull();
    fixture.destroy();
  });

  it('never renders the address or phone of a masked recipient in the generate dialog', async () => {
    const masked = makeShipment({
      label_recipient: {
        masked: true,
        name: 'Client protégé',
        // Defensive: even if the server leaked fields, a masked preview must not render them.
        street_lines: ['12 rue des Lilas'],
        postcode: '75011',
        city: 'Paris',
        country_code: 'FR',
        phone: '+33612345678',
        email: 'alice@example.invalid',
        pickup_point: null,
      },
      pickup_point_snapshot: PICKUP_SNAPSHOT,
      suggested_label_weight_grams: 0,
    });
    const fixture = await create(makeOrder(), shipmentsOf(masked));
    const dialog = await openDialogFrom(fixture, 'generate-label-button');
    const text = dialogText();
    expect(text).toContain('Client protégé');
    expect(text).toContain('masqués pour votre rôle');
    expect(text).not.toContain('12 rue des Lilas');
    expect(text).not.toContain('+33612345678');
    expect(text).not.toContain('alice@example.invalid');
    // The frozen pick-up point (public data) is still shown and the empty weight must be typed.
    expect(text).toContain('Tabac du Coin');
    expect(text).toContain('5 avenue de la République');
    const input = document.querySelector<HTMLInputElement>('[data-testid="label-weight-input"]')!;
    expect(input.value).toBe('');
    expect(
      document.querySelector<HTMLButtonElement>('[data-testid="label-generate-submit"]')!.disabled,
    ).toBe(true);
    dialog.close(undefined);
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.destroy();
  });

  it('opens the generate dialog prefilled with the suggested weight and posts the confirmed weight', async () => {
    const fixture = await create(
      makeOrder(),
      shipmentsOf(makeShipment({ suggested_label_weight_grams: 1500 })),
    );
    const root = fixtureElement(fixture);
    const dialog = await openDialogFrom(fixture, 'generate-label-button');
    const input = document.querySelector<HTMLInputElement>('[data-testid="label-weight-input"]')!;
    expect(input.value).toBe('1500');
    expect(dialogText()).toContain('12 rue des Lilas');
    expect(dialogText()).toContain("Format de l'étiquette");
    const submit = document.querySelector<HTMLButtonElement>('[data-testid="label-generate-submit"]')!;
    expect(submit.disabled).toBe(false);
    submit.click();
    fixture.detectChanges();
    const post = http.expectOne(
      (r) => r.url === '/api/admin/v1/shipments/shp-1/labels' && r.method === 'POST',
    );
    expect(post.request.body).toEqual({ weight_grams: 1500 });
    post.flush(shipmentLabel({ status: 'requested', job_status: 'pending' }));
    // Closing the dialog refreshes the shipment list and announces the request.
    let reload: TestRequest | undefined;
    await vi.waitFor(() => {
      const matches = http.match((r) => r.url === '/api/admin/v1/orders/order-1/shipments');
      reload = matches[0];
      expect(matches).toHaveLength(1);
    });
    reload!.flush(shipmentsOf(makeShipment({ labels: [shipmentLabel({ status: 'requested' })] })));
    await settle(fixture);
    expect(
      root.querySelector('[data-testid="shipment-live-region"]')?.textContent,
    ).toContain('Étiquette demandée');
    expect(root.querySelector('[data-testid="label-job-progress"]')?.textContent).toContain(
      "En file d'attente",
    );
    fixture.destroy();
  });

  it('shows the preparation job progress for a requested label', async () => {
    const fixture = await create(
      makeOrder(),
      shipmentsOf(
        makeShipment({ id: 'shp-1', shipment_number: 'SHP-1', labels: [shipmentLabel({ id: 'l1', job_status: 'pending' })] }),
        makeShipment({ id: 'shp-2', shipment_number: 'SHP-2', labels: [shipmentLabel({ id: 'l2', job_status: 'processing' })] }),
        makeShipment({ id: 'shp-3', shipment_number: 'SHP-3', labels: [shipmentLabel({ id: 'l3', job_status: 'dead' })] }),
      ),
    );
    const progress = Array.from(
      fixtureElement(fixture).querySelectorAll('[data-testid="label-job-progress"]'),
    ).map((element) => element.textContent ?? '');
    expect(progress[0]).toContain("En file d'attente");
    expect(progress[1]).toContain('En cours de génération…');
    expect(progress[2]).toContain('Échec de la préparation');
    fixture.destroy();
  });

  it('polls the shipment list while a label is requested and announces the job end', async () => {
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] });
    const requested = shipmentLabel({ id: 'lbl-1', status: 'requested', job_status: 'processing' });
    const fixture = await create(makeOrder(), shipmentsOf(makeShipment({ labels: [requested] })));
    const root = fixtureElement(fixture);
    const live = () =>
      root.querySelector('[data-testid="shipment-live-region"]')?.textContent?.trim() ?? '';
    expect(live()).toBe('');

    vi.advanceTimersByTime(2000);
    TestBed.tick();
    const poll = http.expectOne((r) => r.url === '/api/admin/v1/orders/order-1/shipments');
    poll.flush(
      shipmentsOf(
        makeShipment({
          labels: [
            shipmentLabel({
              id: 'lbl-1',
              status: 'created',
              job_status: 'completed',
              parcel_number: 'MR-555',
              label_format: 'a4',
              file_available: true,
              download_allowed: true,
              void_allowed: true,
            }),
          ],
        }),
      ),
    );
    await settle(fixture);
    expect(live()).toContain("Étiquette prête pour l'expédition SHP-2026-000001");
    expect(root.querySelector('[data-testid="label-parcel-number"]')?.textContent).toContain(
      'MR-555',
    );

    // No label is requested any more: polling stops.
    vi.advanceTimersByTime(6000);
    TestBed.tick();
    http.expectNone((r) => r.url === '/api/admin/v1/orders/order-1/shipments');
    fixture.destroy();
  });

  it('announces a failed or uncertain job end and cancels polling on destroy', async () => {
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] });
    const requested = shipmentLabel({ id: 'lbl-1', status: 'requested', job_status: 'pending' });
    const failedFixture = await create(
      makeOrder(),
      shipmentsOf(makeShipment({ labels: [requested] })),
    );
    const failedRoot = fixtureElement(failedFixture);

    vi.advanceTimersByTime(2000);
    TestBed.tick();
    http
      .expectOne((r) => r.url === '/api/admin/v1/orders/order-1/shipments')
      .flush(
        shipmentsOf(
          makeShipment({
            labels: [
              shipmentLabel({
                id: 'lbl-1',
                status: 'failed',
                job_status: 'dead',
                failure_category: 'carrier_refused',
                failure_message: 'Le transporteur a refusé l’étiquette.',
              }),
            ],
          }),
        ),
      );
    await settle(failedFixture);
    expect(failedRoot.querySelector('[data-testid="shipment-live-region"]')?.textContent).toContain(
      "La génération de l'étiquette a échoué pour l'expédition SHP-2026-000001",
    );
    failedFixture.destroy();

    // An uncertain outcome is announced too, with the portal verification advice.
    const uncertainFixture = await create(
      makeOrder(),
      shipmentsOf(makeShipment({ labels: [requested] })),
    );
    const uncertainRoot = fixtureElement(uncertainFixture);
    vi.advanceTimersByTime(2000);
    TestBed.tick();
    http
      .expectOne((r) => r.url === '/api/admin/v1/orders/order-1/shipments')
      .flush(
        shipmentsOf(
          makeShipment({
            labels: [
              shipmentLabel({
                id: 'lbl-1',
                status: 'uncertain',
                job_status: 'completed',
                portal_url: 'https://portal.example.test',
                retry_allowed: true,
                void_allowed: true,
              }),
            ],
          }),
        ),
      );
    await settle(uncertainFixture);
    expect(
      uncertainRoot.querySelector('[data-testid="shipment-live-region"]')?.textContent,
    ).toContain("L'issue de l'étiquette est incertaine pour l'expédition SHP-2026-000001");
    uncertainFixture.destroy();

    // A second fixture with a still-requested label must stop polling when destroyed.
    const second = await create(makeOrder(), shipmentsOf(makeShipment({ labels: [requested] })));
    second.destroy();
    vi.advanceTimersByTime(6000);
    TestBed.tick();
    http.expectNone((r) => r.url === '/api/admin/v1/orders/order-1/shipments');
  });

  it('uses the carrier cancellation service for a created label when the carrier supports it', async () => {
    const created = shipmentLabel({
      status: 'created',
      carrier_code: 'chronopost',
      job_status: 'completed',
      parcel_number: 'MR-777',
      label_format: 'a4',
      file_available: true,
      download_allowed: true,
      void_allowed: true,
    });
    const fixture = await create(
      makeOrder(),
      shipmentsOf(
        makeShipment({
          carrier_code: 'chronopost',
          labels: [created],
          label_capability: capability({ supports_cancellation: true }),
        }),
      ),
    );
    const dialog = await openDialogFrom(fixture, 'label-void-button');
    const data = (dialog.componentInstance as unknown as { data: { mode: string; carrierTitle: string } }).data;
    expect(data.mode).toBe('carrier');
    expect(data.carrierTitle).toBe('Chronopost');
    expect(dialogText()).toContain("service d'annulation de Chronopost");
    expect(document.querySelector('[data-testid="label-void-confirm"]')).toBeNull();
    // A second entry point lets the operator declare a portal cancellation already observed,
    // without calling the carrier again (P14H-021).
    const root = fixtureElement(fixture);
    expect(root.querySelector('[data-testid="label-void-portal-button"]')?.textContent).toContain(
      'Confirmer une annulation sur le portail',
    );
    dialog.close(undefined);
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.destroy();
  });

  it('offers the portal reconciliation entry for a created label in portal mode', async () => {
    const created = shipmentLabel({
      id: 'lbl-1',
      status: 'created',
      carrier_code: 'chronopost',
      job_status: 'completed',
      parcel_number: 'CHR-1',
      label_format: 'a4',
      file_available: true,
      download_allowed: true,
      void_allowed: true,
      portal_url: 'https://portal.chronopost.example.test',
    });
    const fixture = await create(
      makeOrder(),
      shipmentsOf(
        makeShipment({
          carrier_code: 'chronopost',
          labels: [created],
          label_capability: capability({ supports_cancellation: true, can_generate: false }),
        }),
      ),
    );
    const dialog = await openDialogFrom(fixture, 'label-void-portal-button');
    const data = (dialog.componentInstance as unknown as { data: { mode: string } }).data;
    expect(data.mode).toBe('portal');
    const text = dialogText();
    expect(text).toContain("Confirmer l'annulation sur le portail ?");
    expect(text).toContain('portail de Chronopost');
    expect(text).toContain("Gelyan n'appelle aucun service d'annulation du transporteur");
    expect(document.querySelector('[data-testid="label-void-confirm"]')).not.toBeNull();
    // No carrier call is triggered by this explicit portal declaration.
    http.expectNone((r) => r.url.includes('/void'));
    dialog.close(undefined);
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.destroy();
  });

  it('hides the delete action on label-generated tracking rows and keeps manual rows editable', async () => {
    const manual = track({ id: 'trk-manual', tracking_number: 'MANUAL-1', tracking_url: null });
    const labelTrack = track({
      id: 'trk-label',
      carrier_code: 'mondial_relay',
      tracking_number: 'MR-4242',
      tracking_url: 'https://tracking.example.test/MR-4242',
      source_label_id: 'lbl-1',
    });
    const created = shipmentLabel({
      id: 'lbl-1',
      status: 'created',
      parcel_number: 'MR-4242',
      label_format: 'a4',
      file_available: true,
      download_allowed: true,
      void_allowed: true,
      job_status: 'completed',
    });
    const fixture = await create(
      makeOrder(),
      shipmentsOf(makeShipment({ labels: [created], tracks: [manual, labelTrack] })),
    );
    const root = fixtureElement(fixture);
    const labelRow = root.querySelector<HTMLElement>('[data-testid="shipment-track"][data-track-id="trk-label"]')!;
    expect(labelRow.querySelector('[data-testid="track-label-origin"]')?.textContent).toContain(
      "Ajouté par l'étiquette",
    );
    // A label-generated row is removed only by voiding its label: no delete button.
    expect(labelRow.querySelector('button')).toBeNull();

    const manualRow = root.querySelector<HTMLElement>('[data-testid="shipment-track"][data-track-id="trk-manual"]')!;
    expect(manualRow.querySelector('[data-testid="track-label-origin"]')).toBeNull();
    const remove = manualRow.querySelector<HTMLButtonElement>('button')!;
    expect(remove.textContent).toContain('Supprimer');
    remove.click();
    fixture.detectChanges();
    const request = http.expectOne(
      (r) => r.method === 'DELETE' && r.url === '/api/admin/v1/shipments/shp-1/tracks/trk-manual',
    );
    request.flush(null, { status: 204, statusText: 'No Content' });
    await new Promise((resolve) => setTimeout(resolve, 0));
    http
      .expectOne((r) => r.url === '/api/admin/v1/orders/order-1/shipments')
      .flush(shipmentsOf(makeShipment({ labels: [created], tracks: [labelTrack] })));
    await settle(fixture);
    fixture.destroy();
  });

  it('links a label to its own tracking row by provenance, never to a homonym manual row', async () => {
    const created = shipmentLabel({
      id: 'lbl-1',
      status: 'created',
      carrier_code: 'mondial_relay',
      parcel_number: 'MR-777',
      label_format: 'a4',
      file_available: true,
      download_allowed: true,
      void_allowed: true,
      job_status: 'completed',
    });
    const manual = track({
      id: 'trk-manual',
      carrier_code: 'mondial_relay',
      tracking_number: 'MR-777',
      tracking_url: 'https://manual.example.test/wrong',
      source_label_id: null,
    });
    const labelTrack = track({
      id: 'trk-label',
      carrier_code: 'mondial_relay',
      tracking_number: 'MR-777',
      tracking_url: 'https://tracking.example.test/right',
      source_label_id: 'lbl-1',
    });
    // Manual homonym first, then the label row.
    const fixture = await create(
      makeOrder(),
      shipmentsOf(
        makeShipment({
          carrier_code: 'mondial_relay',
          labels: [created],
          tracks: [manual, labelTrack],
        }),
      ),
    );
    let link = fixtureElement(fixture).querySelector<HTMLAnchorElement>(
      'a[data-testid="label-tracking-link"]',
    );
    expect(link?.getAttribute('href')).toBe('https://tracking.example.test/right');
    fixture.destroy();

    // Label row first, manual homonym second: still the label row's URL.
    const reversed = await create(
      makeOrder(),
      shipmentsOf(
        makeShipment({
          carrier_code: 'mondial_relay',
          labels: [created],
          tracks: [labelTrack, manual],
        }),
      ),
    );
    link = fixtureElement(reversed).querySelector<HTMLAnchorElement>(
      'a[data-testid="label-tracking-link"]',
    );
    expect(link?.getAttribute('href')).toBe('https://tracking.example.test/right');
    reversed.destroy();

    // A label row without URL is not linked to a manual homonym's URL.
    const noLabelUrl = await create(
      makeOrder(),
      shipmentsOf(
        makeShipment({
          carrier_code: 'mondial_relay',
          labels: [created],
          tracks: [{ ...labelTrack, tracking_url: null }, manual],
        }),
      ),
    );
    expect(
      fixtureElement(noLabelUrl).querySelector('a[data-testid="label-tracking-link"]'),
    ).toBeNull();
    noLabelUrl.destroy();
  });

  it('warns that a tracking link added to an already shipped shipment is not in the dispatch email', async () => {
    const shipped = await create(makeOrder(), shipmentsOf(makeShipment({ status: 'shipped' })));
    expect(
      fixtureElement(shipped).querySelector('[data-testid="label-late-tracking-warning"]')
        ?.textContent,
    ).toContain("e-mail d'expédition a déjà été envoyé au client");
    shipped.destroy();

    const inTransit = await create(makeOrder(), shipmentsOf(makeShipment({ status: 'in_transit' })));
    expect(
      fixtureElement(inTransit).querySelector('[data-testid="label-late-tracking-warning"]'),
    ).not.toBeNull();
    inTransit.destroy();

    const created = await create(makeOrder(), shipmentsOf(makeShipment({ status: 'created' })));
    expect(
      fixtureElement(created).querySelector('[data-testid="label-late-tracking-warning"]'),
    ).toBeNull();
    created.destroy();
  });

  it('keeps the portal link but hides retry when the label is not retryable (P14H-023)', async () => {
    const uncertain = shipmentLabel({
      status: 'uncertain',
      carrier_reference: 'MR-UNCERTAIN-9',
      portal_url: 'https://portal.example.test/suivi',
      retry_allowed: false,
      void_allowed: true,
    });
    const fixture = await create(
      makeOrder(),
      shipmentsOf(
        makeShipment({
          carrier_code: 'mondial_relay',
          labels: [uncertain],
          label_capability: capability({
            can_generate: false,
            supports_cancellation: false,
            generate_blocked_reason:
              'Cette expédition est annulée, livrée ou retournée : aucune étiquette ne peut être générée.',
          }),
        }),
      ),
    );
    const root = fixtureElement(fixture);
    expect(root.querySelector('[data-testid="label-portal-link"]')).not.toBeNull();
    expect(root.querySelector('[data-testid="label-retry-button"]')).toBeNull();
    expect(root.querySelector('[data-testid="label-void-button"]')).not.toBeNull();
    expect(root.querySelector('[data-testid="label-blocked-reason"]')?.textContent).toContain(
      'annulée, livrée ou retournée',
    );
    fixture.destroy();
  });

  it('renders repeated per-shipment generate actions as secondary buttons (P14H-040)', async () => {
    const fixture = await create(
      makeOrder(),
      shipmentsOf(
        makeShipment({ id: 'shp-1', shipment_number: 'SHP-1' }),
        makeShipment({ id: 'shp-2', shipment_number: 'SHP-2' }),
      ),
    );
    const root = fixtureElement(fixture);
    const generate = Array.from(
      root.querySelectorAll<HTMLButtonElement>('[data-testid="generate-label-button"]'),
    );
    expect(generate).toHaveLength(2);
    for (const button of generate) {
      expect(button.classList.contains('mat-mdc-outlined-button'), button.className).toBe(true);
      expect(button.classList.contains('mat-mdc-unelevated-button')).toBe(false);
    }
    const primary = Array.from(root.querySelectorAll<HTMLButtonElement>('button')).filter(
      (button) => button.classList.contains('mat-mdc-unelevated-button'),
    );
    expect(primary).toHaveLength(1);
    expect(primary[0].textContent).toContain('Nouvelle expédition');
    fixture.destroy();
  });

  it('keeps the generate dialog open on Escape/backdrop while the request is in flight (P14H-020)', async () => {
    const fixture = await create(
      makeOrder(),
      shipmentsOf(makeShipment({ suggested_label_weight_grams: 1500 })),
    );
    // Escape before submit closes the dialog normally.
    await openDialogFrom(fixture, 'generate-label-button');
    pressEscape();
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.detectChanges();
    expect(TestBed.inject(MatDialog).openDialogs.length).toBe(0);

    const dialog = await openDialogFrom(fixture, 'generate-label-button');
    document.querySelector<HTMLButtonElement>('[data-testid="label-generate-submit"]')!.click();
    fixture.detectChanges();
    const post = http.expectOne(
      (r) => r.url === '/api/admin/v1/shipments/shp-1/labels' && r.method === 'POST',
    );
    expect(dialog.disableClose).toBe(true);
    // Escape and a backdrop click while the request is pending change nothing and send no
    // second request.
    pressEscape();
    document.querySelector<HTMLElement>('.cdk-overlay-backdrop')?.click();
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.detectChanges();
    expect(TestBed.inject(MatDialog).openDialogs.length).toBe(1);
    http.expectNone((r) => r.url === '/api/admin/v1/shipments/shp-1/labels');

    // A refusal unlocks the dialog and keeps the error visible.
    post.flush(
      { type: 'urn:gelyan:error:label_already_exists', title: 'Conflict' },
      { status: 409, statusText: 'Conflict' },
    );
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.detectChanges();
    expect(dialog.disableClose).toBe(false);
    expect(document.querySelector('[data-testid="label-generate-error"]')?.textContent).toContain(
      'déjà demandée',
    );
    http
      .expectOne((r) => r.url === '/api/admin/v1/orders/order-1/shipments')
      .flush(shipmentsOf(makeShipment()));
    await settle(fixture);
    pressEscape();
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.detectChanges();
    expect(TestBed.inject(MatDialog).openDialogs.length).toBe(0);
    fixture.destroy();
  });

  it('keeps the last reliable shipments on a transient poll error and recovers once (P14H-024)', async () => {
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] });
    const requested = shipmentLabel({ id: 'lbl-1', status: 'requested', job_status: 'processing' });
    const fixture = await create(makeOrder(), shipmentsOf(makeShipment({ labels: [requested] })));
    const root = fixtureElement(fixture);

    vi.advanceTimersByTime(2000);
    TestBed.tick();
    http
      .expectOne((r) => r.url === '/api/admin/v1/orders/order-1/shipments')
      .flush(
        { title: 'Service unavailable' },
        { status: 503, statusText: 'Service Unavailable' },
      );
    await settle(fixture);
    // The last good list stays visible with a French notice and a manual retry.
    expect(root.textContent).toContain('SHP-2026-000001');
    expect(root.querySelector('[data-testid="label-job-progress"]')?.textContent).toContain(
      'En cours de génération',
    );
    const notice = root.querySelector('[data-testid="shipments-refresh-error"]')?.textContent ?? '';
    expect(notice).toContain('Le dernier état connu reste affiché');
    expect(notice).toContain('toutes les 2 secondes');
    expect(root.querySelector('[data-testid="shipments-retry-button"]')).not.toBeNull();

    // The poll kept running through the error: the next tick recovers and announces once.
    vi.advanceTimersByTime(2000);
    TestBed.tick();
    http
      .expectOne((r) => r.url === '/api/admin/v1/orders/order-1/shipments')
      .flush(
        shipmentsOf(
          makeShipment({
            labels: [
              shipmentLabel({
                id: 'lbl-1',
                status: 'created',
                job_status: 'completed',
                parcel_number: 'MR-555',
                label_format: 'a4',
                file_available: true,
                download_allowed: true,
                void_allowed: true,
              }),
            ],
          }),
        ),
      );
    await settle(fixture);
    expect(root.querySelector('[data-testid="shipments-refresh-error"]')).toBeNull();
    expect(root.querySelector('[data-testid="label-parcel-number"]')?.textContent).toContain(
      'MR-555',
    );
    const live = root.querySelector('[data-testid="shipment-live-region"]')?.textContent ?? '';
    expect(live).toContain("Étiquette prête pour l'expédition SHP-2026-000001");
    expect(live.match(/Étiquette prête/g)).toHaveLength(1);
    // Polling stops after the confirmed end.
    vi.advanceTimersByTime(6000);
    TestBed.tick();
    http.expectNone((r) => r.url === '/api/admin/v1/orders/order-1/shipments');
    fixture.destroy();
  });

  it('explains an initial shipments load failure in French and retries on demand (P14H-024)', async () => {
    const fixture = TestBed.createComponent(OrderShipmentsSectionComponent);
    fixture.componentRef.setInput('orderId', 'order-1');
    fixture.componentRef.setInput('order', makeOrder());
    fixture.detectChanges();
    http
      .expectOne((r) => r.url === '/api/admin/v1/orders/order-1/shipments')
      .flush(
        { title: 'Service unavailable' },
        { status: 503, statusText: 'Service Unavailable' },
      );
    await settle(fixture);
    const root = fixtureElement(fixture);
    expect(root.querySelector('[data-testid="shipments-refresh-error"]')?.textContent).toContain(
      'Impossible de charger les expéditions pour le moment.',
    );
    root.querySelector<HTMLButtonElement>('[data-testid="shipments-retry-button"]')!.click();
    fixture.detectChanges();
    http
      .expectOne((r) => r.url === '/api/admin/v1/orders/order-1/shipments')
      .flush(shipmentsOf(makeShipment()));
    await settle(fixture);
    expect(root.querySelector('[data-testid="shipments-refresh-error"]')).toBeNull();
    expect(root.textContent).toContain('SHP-2026-000001');
    fixture.destroy();
  });
});
