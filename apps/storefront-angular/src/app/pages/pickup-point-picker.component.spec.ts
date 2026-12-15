import { HttpErrorResponse } from '@angular/common/http';
import { signal } from '@angular/core';
import { ComponentFixture, TestBed } from '@angular/core/testing';
import type {
  CartDto,
  PickupPointSearchItemDto,
  PickupPointSearchResponseDto,
  PickupPointSnapshotDto,
  SearchPickupPointsParams,
} from '@gelyan/sdk-angular';
import { vi } from 'vitest';

import { CartStateService } from '../core/cart-state.service';
import {
  PickupPointPickerComponent,
  normalizePickupPostcode,
  validatePickupPostcode,
} from './pickup-point-picker.component';

const POINT_1: PickupPointSearchItemDto = {
  id: 'FR-066974',
  carrier_code: 'mondial_relay',
  method_code: 'relay',
  name: 'TABAC DE LA ROQUETTE',
  street_lines: ['42 RUE DE LA ROQUETTE'],
  postcode: '75011',
  city: 'PARIS',
  country_code: 'FR',
  distance_meters: 350,
  distance_display: '350 m',
  point_kind: 'shop',
  point_kind_label: 'Commerce',
  opening_hours: [
    { weekday: 1, day_label: 'Lundi', hours_display: '08:00 – 19:30' },
    { weekday: 2, day_label: 'Mardi', hours_display: '08:00 – 19:30' },
  ],
  closures: [{ from: '2026-07-14', to: '2026-07-16', display: 'Fermé du 14/07/2026 au 16/07/2026' }],
  wheelchair_accessible: true,
};

const POINT_2: PickupPointSearchItemDto = {
  id: 'FR-075112',
  carrier_code: 'mondial_relay',
  method_code: 'relay',
  name: 'LOCKER BASTILLE',
  street_lines: ['18 BOULEVARD RICHARD LENOIR'],
  postcode: '75011',
  city: 'PARIS',
  country_code: 'FR',
  distance_meters: 1400,
  distance_display: '1,4 km',
  point_kind: 'locker',
  point_kind_label: 'Consigne 24/7',
  opening_hours: [{ weekday: 1, day_label: 'Lundi', hours_display: '00:00 – 23:59' }],
  closures: [],
  wheelchair_accessible: false,
};

const SNAP_2: PickupPointSnapshotDto = {
  schema: 1,
  carrier_code: 'mondial_relay',
  method_code: 'relay',
  point_id: 'FR-075112',
  name: 'LOCKER BASTILLE',
  street_lines: ['18 BOULEVARD RICHARD LENOIR'],
  postcode: '75011',
  city: 'PARIS',
  country_code: 'FR',
  opening_hours: [{ weekday: 1, day_label: 'Lundi', hours_display: '00:00 – 23:59' }],
  selected_at: '2026-07-01T10:00:00Z',
  selected_at_display: '01/07/2026 12:00',
  checked_at: '2026-07-01T10:00:00Z',
  checked_at_display: '01/07/2026 12:00',
  is_unverified: false,
};

function setup(
  searchImpl: (params: SearchPickupPointsParams) => Promise<PickupPointSearchResponseDto>,
  selectImpl?: (
    carrierCode: string,
    methodCode: string,
    pickupPointId?: string,
    pickupCountryCode?: string,
  ) => Promise<CartDto>,
) {
  TestBed.configureTestingModule({
    imports: [PickupPointPickerComponent],
    providers: [
      {
        provide: CartStateService,
        useValue: {
          searchPickupPoints: searchImpl,
          selectShipping:
            selectImpl ??
            (async () => ({ pickup_point_snapshot: SNAP_2 }) as unknown as CartDto),
          cart: signal(null).asReadonly(),
        } satisfies Partial<CartStateService>,
      },
    ],
  });
  const fixture: ComponentFixture<PickupPointPickerComponent> = TestBed.createComponent(
    PickupPointPickerComponent,
  );
  fixture.componentRef.setInput('carrierCode', 'mondial_relay');
  fixture.componentRef.setInput('methodCode', 'relay');
  fixture.componentRef.setInput('initialPostcode', '75011');
  fixture.componentRef.setInput('initialCountry', 'FR');
  fixture.detectChanges();
  return fixture;
}

describe('PickupPointPickerComponent (P1.4b)', () => {
  it('validates FR, BE and LU postcodes cleanly', () => {
    expect(validatePickupPostcode('FR', '75011')).toBeNull();
    expect(validatePickupPostcode('FR', '7501')).toContain('5 chiffres');
    expect(validatePickupPostcode('BE', '1000')).toBeNull();
    expect(validatePickupPostcode('BE', '75011')).toContain('4 chiffres');
    expect(validatePickupPostcode('LU', '1111')).toBeNull();
    expect(validatePickupPostcode('LU', 'L-1111')).toBeNull();
  });

  it('stages radio changes without calling API until confirm button (MR-07) and keeps aria-live mounted (MR-08)', async () => {
    const search = vi.fn(async (_params: SearchPickupPointsParams): Promise<PickupPointSearchResponseDto> => ({
      carrier_code: 'mondial_relay',
      method_code: 'relay',
      country_code: 'FR',
      postcode: '75011',
      points: [POINT_1, POINT_2],
    }));
    const selectShipping = vi.fn(async () => ({ pickup_point_snapshot: SNAP_2 }) as unknown as CartDto);
    const fixture = setup(search, selectShipping);
    const chosen: PickupPointSnapshotDto[] = [];
    fixture.componentInstance.pointSelected.subscribe((v) => {
      chosen.push(v);
      fixture.componentRef.setInput('selectedSnapshot', v);
    });

    const searchBtn = fixture.nativeElement.querySelector('[data-testid="pickup-search-btn"]') as HTMLButtonElement;
    searchBtn.click();
    await fixture.whenStable();
    fixture.detectChanges();

    const live = fixture.nativeElement.querySelector('[data-testid="pickup-live-status"]') as HTMLElement;
    expect(live.getAttribute('aria-live')).toBe('polite');
    expect(live.textContent).toContain('2 points relais trouvés');

    const cards = fixture.nativeElement.querySelectorAll('[data-testid="pickup-point-card"]');
    expect(cards.length).toBe(2);
    expect(cards[0].textContent).toContain('TABAC DE LA ROQUETTE');
    expect(cards[0].textContent).toContain('350 m');
    expect(cards[0].textContent).toContain('Accessible PMR');
    expect(cards[0].textContent).toContain('Fermé du 14/07/2026 au 16/07/2026');

    const confirmBtn = fixture.nativeElement.querySelector('[data-testid="pickup-confirm-btn"]') as HTMLButtonElement;
    expect(confirmBtn.disabled).toBe(true);

    // Moving across radios #1 -> #2 must NOT call selectShipping or collapse the list (MR-07)
    (cards[0].querySelector('input[type="radio"]') as HTMLInputElement).click();
    fixture.detectChanges();
    (cards[1].querySelector('input[type="radio"]') as HTMLInputElement).click();
    fixture.detectChanges();
    expect(selectShipping).not.toHaveBeenCalled();
    expect(fixture.nativeElement.querySelectorAll('[data-testid="pickup-point-card"]').length).toBe(2);
    expect(confirmBtn.disabled).toBe(false);

    // Explicit confirmation submits ONCE for point #2
    confirmBtn.click();
    await fixture.whenStable();
    fixture.detectChanges();
    expect(selectShipping).toHaveBeenCalledTimes(1);
    expect(selectShipping).toHaveBeenCalledWith('mondial_relay', 'relay', 'FR-075112', 'FR');
    expect(chosen).toEqual([SNAP_2]);

    // MR-08: aria-live status region stays mounted after selection and announces the chosen point
    const liveAfter = fixture.nativeElement.querySelector('[data-testid="pickup-live-status"]') as HTMLElement;
    expect(liveAfter).not.toBeNull();
    expect(liveAfter.textContent).toContain('Point relais sélectionné : LOCKER BASTILLE');
  });

  it('clears stale search results when methodCode changes (MR-09)', async () => {
    const search = vi.fn(async (): Promise<PickupPointSearchResponseDto> => ({
      carrier_code: 'mondial_relay',
      method_code: 'relay',
      country_code: 'FR',
      postcode: '75011',
      points: [POINT_1],
    }));
    const fixture = setup(search);
    (fixture.nativeElement.querySelector('[data-testid="pickup-search-btn"]') as HTMLButtonElement).click();
    await fixture.whenStable();
    fixture.detectChanges();
    expect(fixture.nativeElement.querySelectorAll('[data-testid="pickup-point-card"]').length).toBe(1);

    fixture.componentRef.setInput('methodCode', 'relay_xl');
    fixture.detectChanges();
    expect(fixture.nativeElement.querySelectorAll('[data-testid="pickup-point-card"]').length).toBe(0);
  });

  it('prevents default form submission when pressing Enter on a staged radio (MR-14)', async () => {
    const search = vi.fn(async (): Promise<PickupPointSearchResponseDto> => ({
      carrier_code: 'mondial_relay',
      method_code: 'relay',
      country_code: 'FR',
      postcode: '75011',
      points: [POINT_1, POINT_2],
    }));
    const selectShipping = vi.fn(async () => ({ pickup_point_snapshot: SNAP_2 }) as unknown as CartDto);
    const fixture = setup(search, selectShipping);

    (fixture.nativeElement.querySelector('[data-testid="pickup-search-btn"]') as HTMLButtonElement).click();
    await fixture.whenStable();
    fixture.detectChanges();

    const radio2 = fixture.nativeElement.querySelectorAll('input[type="radio"]')[1] as HTMLInputElement;
    radio2.click();
    fixture.detectChanges();

    const enterEvent = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true });
    radio2.dispatchEvent(enterEvent);
    await fixture.whenStable();
    fixture.detectChanges();

    expect(enterEvent.defaultPrevented).toBe(true);
    expect(selectShipping).toHaveBeenCalledTimes(1);
    expect(selectShipping).toHaveBeenCalledWith('mondial_relay', 'relay', 'FR-075112', 'FR');
  });

  it('displays temporary unavailability alert on 503 and rate-limit alert on 429', async () => {
    const search = vi
      .fn<(params: SearchPickupPointsParams) => Promise<PickupPointSearchResponseDto>>()
      .mockRejectedValueOnce(
        new HttpErrorResponse({
          status: 503,
          error: {
            type: 'urn:gelyan:error:pickup_search_unavailable',
            title: 'Service unavailable',
            status: 503,
          },
        }),
      );
    const fixture = setup(search);
    const searchBtn = fixture.nativeElement.querySelector('[data-testid="pickup-search-btn"]') as HTMLButtonElement;
    searchBtn.click();
    await fixture.whenStable();
    fixture.detectChanges();

    const alertText = (fixture.nativeElement.querySelector('[data-testid="pickup-search-error"]') as HTMLElement)
      .textContent ?? '';
    expect(alertText).toContain('momentanément indisponible');

    search.mockRejectedValueOnce(
      new HttpErrorResponse({
        status: 429,
        error: {
          type: 'urn:gelyan:error:too_many_requests',
          title: 'Too many requests',
          status: 429,
          retry_after_seconds: 120,
        },
      }),
    );
    searchBtn.click();
    await fixture.whenStable();
    fixture.detectChanges();

    const retryText = (fixture.nativeElement.querySelector('[data-testid="pickup-search-error"]') as HTMLElement)
      .textContent ?? '';
    expect(retryText).toContain('2 minutes');
  });

  it('renders a selected frozen snapshot summary', () => {
    const fixture = setup(vi.fn());
    fixture.componentRef.setInput('selectedSnapshot', SNAP_2);
    fixture.detectChanges();

    const summary = fixture.nativeElement.querySelector('[data-testid="selected-pickup-point"]') as HTMLElement;
    expect(summary.textContent).toContain('LOCKER BASTILLE');
    expect(summary.textContent).toContain('75011 PARIS');
  });

  it('accepts and normalizes L1111, L-1111 and L 1111 like the API (P14B-020)', () => {
    for (const raw of ['L1111', 'L-1111', 'L 1111', 'l-1111', ' 1111 ']) {
      expect(validatePickupPostcode('LU', raw)).toBeNull();
      expect(normalizePickupPostcode('LU', raw)).toBe('1111');
    }
    expect(normalizePickupPostcode('FR', ' 75011 ')).toBe('75011');
  });

  it('sends the normalized Luxembourg postcode to the API (P14B-020)', async () => {
    const search = vi.fn(async (params: SearchPickupPointsParams): Promise<PickupPointSearchResponseDto> => ({
      carrier_code: 'mondial_relay',
      method_code: 'relay',
      country_code: params.country,
      postcode: params.postcode,
      points: [],
    }));
    const fixture = setup(search);
    const select = fixture.nativeElement.querySelector('[data-testid="pickup-country"]') as HTMLSelectElement;
    select.value = 'LU';
    select.dispatchEvent(new Event('change'));
    const input = fixture.nativeElement.querySelector('[data-testid="pickup-postcode"]') as HTMLInputElement;
    input.value = 'L1111';
    input.dispatchEvent(new Event('input'));
    fixture.detectChanges();
    (fixture.nativeElement.querySelector('[data-testid="pickup-search-btn"]') as HTMLButtonElement).click();
    await fixture.whenStable();
    expect(search).toHaveBeenCalledWith(expect.objectContaining({ country: 'LU', postcode: '1111' }));
  });

  it('only offers the countries the active rate serves (P14B-017)', () => {
    const fixture = setup(vi.fn());
    fixture.componentRef.setInput('allowedCountries', ['BE']);
    fixture.detectChanges();
    const options = [
      ...(fixture.nativeElement.querySelectorAll('[data-testid="pickup-country"] option') as NodeListOf<HTMLOptionElement>),
    ].map((o) => o.value);
    expect(options).toEqual(['BE']);
    expect((fixture.nativeElement.querySelector('[data-testid="pickup-country"]') as HTMLSelectElement).value).toBe('BE');
  });

  it('ignores a stale response after a country or postcode change and drops staged points (P14B-016)', async () => {
    let release!: (value: PickupPointSearchResponseDto) => void;
    const search = vi.fn(
      () => new Promise<PickupPointSearchResponseDto>((resolve) => (release = resolve)),
    );
    const selectShipping = vi.fn(async () => ({ pickup_point_snapshot: SNAP_2 }) as unknown as CartDto);
    const fixture = setup(search, selectShipping);
    (fixture.nativeElement.querySelector('[data-testid="pickup-search-btn"]') as HTMLButtonElement).click();
    fixture.detectChanges();

    // The buyer edits the postcode while the FR search is still running.
    const input = fixture.nativeElement.querySelector('[data-testid="pickup-postcode"]') as HTMLInputElement;
    input.value = '69001';
    input.dispatchEvent(new Event('input'));
    fixture.detectChanges();
    release({
      carrier_code: 'mondial_relay',
      method_code: 'relay',
      country_code: 'FR',
      postcode: '75011',
      points: [POINT_1, POINT_2],
    });
    await fixture.whenStable();
    fixture.detectChanges();
    expect(fixture.nativeElement.querySelectorAll('[data-testid="pickup-point-card"]').length).toBe(0);
    expect(fixture.nativeElement.querySelector('[data-testid="pickup-confirm-btn"]')).toBeNull();

    // Results of a finished search disappear as soon as the country changes.
    (fixture.nativeElement.querySelector('[data-testid="pickup-search-btn"]') as HTMLButtonElement).click();
    fixture.detectChanges();
    release({
      carrier_code: 'mondial_relay',
      method_code: 'relay',
      country_code: 'FR',
      postcode: '69001',
      points: [POINT_1],
    });
    await fixture.whenStable();
    fixture.detectChanges();
    expect(fixture.nativeElement.querySelectorAll('[data-testid="pickup-point-card"]').length).toBe(1);
    (fixture.nativeElement.querySelector('[data-testid="pickup-point-card"] input') as HTMLInputElement).click();
    fixture.detectChanges();
    const country = fixture.nativeElement.querySelector('[data-testid="pickup-country"]') as HTMLSelectElement;
    country.value = 'BE';
    country.dispatchEvent(new Event('change'));
    fixture.detectChanges();
    expect(fixture.nativeElement.querySelectorAll('[data-testid="pickup-point-card"]').length).toBe(0);
    expect(selectShipping).not.toHaveBeenCalled();
  });

  it('tells the parent while a point selection is in flight (P14B-008)', async () => {
    let finish!: (cart: CartDto) => void;
    const search = vi.fn(async (): Promise<PickupPointSearchResponseDto> => ({
      carrier_code: 'mondial_relay',
      method_code: 'relay',
      country_code: 'FR',
      postcode: '75011',
      points: [POINT_2],
    }));
    const selectShipping = vi.fn(() => new Promise<CartDto>((resolve) => (finish = resolve)));
    const fixture = setup(search, selectShipping);
    const states: boolean[] = [];
    fixture.componentInstance.selectingChange.subscribe((v) => states.push(v));
    (fixture.nativeElement.querySelector('[data-testid="pickup-search-btn"]') as HTMLButtonElement).click();
    await fixture.whenStable();
    fixture.detectChanges();
    (fixture.nativeElement.querySelector('[data-testid="pickup-point-card"] input') as HTMLInputElement).click();
    fixture.detectChanges();
    (fixture.nativeElement.querySelector('[data-testid="pickup-confirm-btn"]') as HTMLButtonElement).click();
    expect(states).toEqual([true]);
    finish({ pickup_point_snapshot: SNAP_2 } as unknown as CartDto);
    await fixture.whenStable();
    expect(states).toEqual([true, false]);
  });
});

describe('PickupPointPickerComponent with two carriers (P1.4c)', () => {
  const query = (fixture: ComponentFixture<PickupPointPickerComponent>, id: string) =>
    (fixture.nativeElement as HTMLElement).querySelector<HTMLElement>(`[data-testid="${id}"]`);

  it('R2: never shows nor preselects a point of the other carrier, even with the same id', async () => {
    const chronopostPoint = {
      ...POINT_2,
      carrier_code: 'chronopost',
      method_code: 'pickup',
      name: 'EPICERIE PICKUP',
    };
    const fixture = setup(async () => ({
      carrier_code: 'chronopost',
      method_code: 'pickup',
      country_code: 'FR',
      postcode: '75011',
      points: [chronopostPoint],
    }));
    fixture.componentRef.setInput('selectedSnapshot', SNAP_2);
    fixture.detectChanges();
    expect(query(fixture, 'selected-pickup-point')).not.toBeNull();
    query(fixture, 'change-pickup-point')?.click();
    fixture.detectChanges();
    query(fixture, 'pickup-search-btn')?.click();
    await fixture.whenStable();
    fixture.detectChanges();
    expect(query(fixture, 'pickup-live-status')?.textContent?.trim()).not.toBe('');

    fixture.componentRef.setInput('carrierCode', 'chronopost');
    fixture.componentRef.setInput('methodCode', 'pickup');
    fixture.detectChanges();
    expect(query(fixture, 'selected-pickup-point')).toBeNull();
    expect(query(fixture, 'pickup-live-status')?.textContent?.trim()).toBe('');

    query(fixture, 'pickup-search-btn')?.click();
    await fixture.whenStable();
    fixture.detectChanges();
    const radio = (fixture.nativeElement as HTMLElement).querySelector<HTMLInputElement>(
      'input[name="pickupPointChoice"]',
    );
    expect(radio?.checked).toBe(false);
    expect((query(fixture, 'pickup-confirm-btn') as HTMLButtonElement).disabled).toBe(true);

    fixture.componentRef.setInput('selectedSnapshot', {
      ...SNAP_2,
      carrier_code: 'chronopost',
      method_code: 'pickup',
      name: 'EPICERIE PICKUP',
    });
    fixture.detectChanges();
    expect(query(fixture, 'selected-pickup-name')?.textContent).toContain('EPICERIE PICKUP');
  });

  it('R4: tells the checkout when the carrier is unavailable, not when the postcode is refused', async () => {
    let status = 503;
    const fixture = setup(async () => {
      throw new HttpErrorResponse({
        status,
        error: {
          type: `urn:gelyan:error:${status === 503 ? 'pickup_search_unavailable' : 'invalid_postcode'}`,
          status,
        },
      });
    });
    let unavailable = 0;
    fixture.componentInstance.searchUnavailable.subscribe(() => unavailable++);
    for (const [next, expected] of [
      [422, 0],
      [503, 1],
    ]) {
      status = next;
      query(fixture, 'pickup-search-btn')?.click();
      await fixture.whenStable();
      fixture.detectChanges();
      expect(unavailable).toBe(expected);
      expect(query(fixture, 'pickup-search-error')).not.toBeNull();
    }
  });

  it('REV-06: tells the checkout when the carrier refuses while a cached point is being chosen', async () => {
    const refuse = vi.fn(async () => {
      throw new HttpErrorResponse({
        status: 503,
        error: { type: 'urn:gelyan:error:pickup_search_unavailable', status: 503 },
      });
    });
    const fixture = setup(
      async () => ({ points: [POINT_1], country: 'FR', postcode: '75011' }) as unknown as PickupPointSearchResponseDto,
      refuse,
    );
    let unavailable = 0;
    fixture.componentInstance.searchUnavailable.subscribe(() => unavailable++);
    query(fixture, 'pickup-search-btn')?.click();
    await fixture.whenStable();
    fixture.detectChanges();
    (fixture.nativeElement as HTMLElement)
      .querySelector<HTMLInputElement>('input[name="pickupPointChoice"]')!
      .click();
    fixture.detectChanges();
    query(fixture, 'pickup-confirm-btn')?.click();
    await fixture.whenStable();
    expect(refuse).toHaveBeenCalledOnce();
    expect(unavailable).toBe(1);
  });
});
