import {
  Component,
  ElementRef,
  computed,
  effect,
  inject,
  input,
  output,
  signal,
  viewChild,
} from '@angular/core';
import type {
  PickupPointSearchItemDto,
  PickupPointSnapshotDto,
  StorefrontCountryDto,
} from '@gelyan/sdk-angular';

import { CartStateService } from '../core/cart-state.service';
import { problemMessage, problemOf } from '../core/problem';
import { AlertComponent } from '../ui/alert.component';
import { ButtonComponent } from '../ui/button.component';
import { FieldComponent } from '../ui/field.component';
import { IconComponent } from '../ui/icon.component';

const SUPPORTED_PICKUP_COUNTRIES = new Set(['FR', 'BE', 'LU']);

const FALLBACK_PICKUP_COUNTRIES: readonly StorefrontCountryDto[] = [
  { code: 'FR', name_fr: 'France', name_en: 'France', is_eu_vat_territory: true },
  { code: 'BE', name_fr: 'Belgique', name_en: 'Belgium', is_eu_vat_territory: true },
  { code: 'LU', name_fr: 'Luxembourg', name_en: 'Luxembourg', is_eu_vat_territory: true },
];

/**
 * Canonical postcode sent to the API: Luxembourg postcodes may be typed `L-1111`, `L 1111` or
 * `L1111` and are sent as the bare 4 digits; other countries are trimmed and upper-cased.
 */
export function normalizePickupPostcode(countryCode: string, rawPostcode: string): string {
  const country = countryCode.trim().toUpperCase();
  const upper = rawPostcode.trim().toUpperCase();
  return country === 'LU' ? upper.replace(/^L[-\s]*/, '') : upper;
}

export function validatePickupPostcode(countryCode: string, rawPostcode: string): string | null {
  const country = countryCode.trim().toUpperCase();
  const normalized = normalizePickupPostcode(country, rawPostcode);
  if (country === 'FR') {
    return /^\d{5}$/.test(normalized)
      ? null
      : 'Saisissez un code postal français à 5 chiffres (ex. 75011).';
  }
  if (country === 'BE') {
    return /^[1-9]\d{3}$/.test(normalized)
      ? null
      : 'Saisissez un code postal belge à 4 chiffres (ex. 1000).';
  }
  if (country === 'LU') {
    return /^\d{4}$/.test(normalized)
      ? null
      : 'Saisissez un code postal luxembourgeois à 4 chiffres (ex. 1111).';
  }
  return normalized.length >= 2 && normalized.length <= 12
    ? null
    : 'Saisissez un code postal valide.';
}

/**
 * Accessible list-only pick-up point selector (Kopang « Granite », no map, no third-party CDN,
 * no browser geolocation). Every distance, opening-hour row and closure string comes pre-formatted
 * in `fr-FR` from `GET /api/store/v1/pickup-points`.
 */
@Component({
  selector: 'kp-pickup-point-picker',
  imports: [AlertComponent, ButtonComponent, FieldComponent, IconComponent],
  template: `
    <div
      id="pickup-picker"
      tabindex="-1"
      class="kp-stack gap-4 border border-border-strong bg-surface p-4 outline-none"
      data-testid="pickup-picker"
    >
      <div class="kp-stack gap-1">
        <h3 class="kp-h4">Choisir un point relais</h3>
        <p class="kp-sm kp-muted">
          Recherchez les points relais disponibles autour de votre code postal.
        </p>
      </div>

      <p
        role="status"
        aria-live="polite"
        aria-atomic="true"
        class="kp-sm kp-muted"
        data-testid="pickup-live-status"
      >
        {{ methodChanging() ? 'Changement de mode de livraison en cours…' : liveAnnouncement() }}
      </p>

      @if (currentSnapshot(); as snap) {
        @if (!changingPoint()) {
          <div
            #selectedSummary
            tabindex="-1"
            class="kp-stack gap-2 border-2 border-border-strong bg-surface-subtle p-4 outline-none"
            data-testid="selected-pickup-point"
          >
            <div class="kp-row flex-wrap justify-between gap-x-2">
              <span class="kp-badge"><kp-icon name="success" size="sm" />Point relais sélectionné</span>
              <button
                type="button"
                class="kp-link kp-sm min-h-11"
                data-testid="change-pickup-point"
                (click)="openSearch()"
              >
                Changer de point relais
              </button>
            </div>
            <p class="kp-strong" data-testid="selected-pickup-name">{{ snap.name }}</p>
            <address class="kp-sm not-italic" data-testid="selected-pickup-address">
              @for (line of snap.street_lines; track $index) {
                <span class="block">{{ line }}</span>
              }
              <span class="block">{{ snap.postcode }} {{ snap.city }} ({{ snap.country_code }})</span>
            </address>
          </div>
        }
      }

      @if (!currentSnapshot() || changingPoint()) {
        <div class="kp-form-cp items-end gap-3" role="search" aria-label="Rechercher un point relais">
          <div class="kp-field">
            <label class="kp-label" for="pickupCountry">Pays du point relais</label>
            <select
              id="pickupCountry"
              class="kp-select"
              data-testid="pickup-country"
              [value]="countryCode()"
              (change)="onCountryChange($any($event.target).value)"
            >
              @for (country of pickupCountries(); track country.code) {
                <option [value]="country.code" [selected]="country.code === countryCode()">{{ country.name_fr }}</option>
              }
            </select>
          </div>

          <kp-field
            label="Code postal"
            for="pickupPostcode"
            [error]="postcodeError()"
          >
            <input
              #postcodeInput
              id="pickupPostcode"
              class="kp-input"
              type="text"
              inputmode="numeric"
              autocomplete="postal-code"
              data-testid="pickup-postcode"
              [value]="postcode()"
              [attr.aria-invalid]="postcodeError() ? 'true' : null"
              [attr.aria-describedby]="postcodeError() ? 'pickupPostcode-error' : null"
              (input)="onPostcodeInput($any($event.target).value)"
              (keydown.enter)="onEnterSearch($event)"
            />
          </kp-field>

          <button
            kpButton="secondary"
            type="button"
            class="self-end"
            data-testid="pickup-search-btn"
            [loading]="searching() || methodChanging()"
            [disabled]="selecting()"
            (click)="search()"
          >
            Rechercher
          </button>
        </div>

        @if (searchError(); as errMsg) {
          <kp-alert [tone]="isServiceUnavailable() ? 'warning' : 'error'" data-testid="pickup-search-error">
            {{ errMsg }}
          </kp-alert>
        }

        @if (hasSearched() && !searching() && !searchError() && results().length === 0) {
          <kp-alert tone="neutral" data-testid="pickup-empty">
            Aucun point relais trouvé pour ce code postal. Essayez un code postal voisin ou un autre mode de livraison.
          </kp-alert>
        }

        @if (results().length > 0) {
          <div class="kp-stack gap-3">
            <h4
              #resultsHeading
              tabindex="-1"
              class="kp-strong kp-sm outline-none"
              data-testid="pickup-results-heading"
            >
              {{ results().length }} point{{ results().length > 1 ? 's' : '' }} relais disponible{{ results().length > 1 ? 's' : '' }}
            </h4>

            <div
              role="radiogroup"
              aria-labelledby="pickup-results-label"
              class="kp-stack gap-3"
              data-testid="pickup-results-list"
            >
              <span id="pickup-results-label" class="kp-sr">Points relais disponibles</span>
              @for (point of results(); track point.id) {
                <div
                  class="kp-stack gap-3 border border-border bg-surface p-3"
                  [class.border-border-strong]="isPointSelected(point)"
                  data-testid="pickup-point-card"
                  [attr.data-point-id]="point.id"
                >
                  <label class="kp-choice kp-check is-radio">
                    <input
                      class="kp-sr"
                      type="radio"
                      name="pickupPointChoice"
                      [value]="point.id"
                      [checked]="isPointChecked(point)"
                      [disabled]="selecting()"
                      (change)="stagePoint(point)"
                      (keydown.enter)="onEnterConfirm($event)"
                    />
                    <span class="kp-check__box"></span>
                    <span class="kp-strong">{{ point.name }}</span>
                    @if (point.distance_display) {
                      <span class="kp-strong kp-sm num" data-testid="pickup-point-distance">
                        {{ point.distance_display }}
                      </span>
                    }
                    <span class="kp-sm kp-muted" style="grid-column: 2 / 4">
                      @for (line of point.street_lines; track $index) {
                        {{ line }},
                      }
                      {{ point.postcode }} {{ point.city }}
                    </span>
                    <span class="kp-row kp-xs gap-2 flex-wrap" style="grid-column: 2 / 4">
                      <span class="kp-badge">{{ point.point_kind_label }}</span>
                      @if (point.wheelchair_accessible === true) {
                        <span class="kp-badge" data-testid="pickup-point-pmr">Accessible PMR</span>
                      }
                    </span>
                  </label>

                  @if (point.closures.length > 0) {
                    <ul class="kp-stack gap-1 kp-xs" data-testid="pickup-point-closures">
                      @for (closure of point.closures; track closure.from + closure.to) {
                        <li class="kp-strong text-warning">{{ closure.display }}</li>
                      }
                    </ul>
                  }

                  @if (point.opening_hours.length > 0) {
                    <details class="kp-sm">
                      <summary class="cursor-pointer kp-link min-h-11 inline-flex items-center">
                        Voir les horaires d’ouverture
                      </summary>
                      <table class="mt-2 w-full border-collapse kp-xs" data-testid="pickup-point-hours">
                        <caption class="kp-sr">Horaires d’ouverture de {{ point.name }}</caption>
                        <thead>
                          <tr class="border-b border-border text-left">
                            <th scope="col" class="py-1 pr-3 font-medium">Jour</th>
                            <th scope="col" class="py-1 font-medium">Horaires</th>
                          </tr>
                        </thead>
                        <tbody>
                          @for (day of point.opening_hours; track day.weekday) {
                            <tr class="border-b border-border/50">
                              <th scope="row" class="py-1 pr-3 text-left font-normal">{{ day.day_label }}</th>
                              <td class="py-1">{{ day.hours_display }}</td>
                            </tr>
                          }
                        </tbody>
                      </table>
                    </details>
                  }
                </div>
              }
            </div>

            <div class="kp-row justify-end">
              <button
                kpButton="primary"
                type="button"
                data-testid="pickup-confirm-btn"
                [loading]="selecting() || methodChanging()"
                [disabled]="!stagedPoint()"
                (click)="confirmSelection()"
              >
                Valider ce point relais
              </button>
            </div>
          </div>
        }
      }
    </div>
  `,
})
export class PickupPointPickerComponent {
  readonly carrierCode = input.required<string>();
  readonly methodCode = input.required<string>();
  readonly initialCountry = input<string>('FR');
  readonly initialPostcode = input<string>('');
  readonly countries = input<readonly StorefrontCountryDto[]>([]);
  readonly selectedSnapshot = input<PickupPointSnapshotDto | null>(null);
  /**
   * Countries the selected rate actually serves for the cart weight (`pickup_countries` of the
   * shipping-rate option). `null` or empty keeps the generic FR/BE/LU list.
   */
  readonly allowedCountries = input<readonly string[] | null>(null);
  /**
   * The shopper picked another delivery method and the API has not answered yet: `carrierCode` still
   * names the carrier being left, so neither a search nor a point selection may start.
   */
  readonly methodChanging = input(false);

  readonly pointSelected = output<PickupPointSnapshotDto>();
  /** The carrier could not answer: the parent checks whether the method is still offered. */
  readonly searchUnavailable = output<void>();
  /** `true` while `PUT /cart/shipping` for a point is in flight (the parent blocks submit). */
  readonly selectingChange = output<boolean>();

  /**
   * The confirmed point of THIS carrier and method. Two carriers may use the same point id, so a
   * snapshot of another carrier or method is never shown nor preselected.
   */
  protected readonly currentSnapshot = computed(() => {
    const snap = this.selectedSnapshot();
    return snap && snap.carrier_code === this.carrierCode() && snap.method_code === this.methodCode()
      ? snap
      : null;
  });

  private readonly cartState = inject(CartStateService);
  private readonly resultsHeading = viewChild<ElementRef<HTMLElement>>('resultsHeading');
  private readonly selectedSummary = viewChild<ElementRef<HTMLElement>>('selectedSummary');
  private readonly postcodeInput = viewChild<ElementRef<HTMLInputElement>>('postcodeInput');

  protected readonly countryCode = signal('FR');
  protected readonly postcode = signal('');
  protected readonly postcodeError = signal<string | null>(null);
  protected readonly searching = signal(false);
  protected readonly selecting = signal(false);
  protected readonly hasSearched = signal(false);
  protected readonly changingPoint = signal(false);
  protected readonly results = signal<readonly PickupPointSearchItemDto[]>([]);
  protected readonly stagedPointId = signal<string | null>(null);
  protected readonly stagedPoint = computed(() => {
    const id = this.stagedPointId();
    if (!id) return null;
    return this.results().find((p) => p.id === id) ?? null;
  });
  protected readonly searchError = signal<string | null>(null);
  protected readonly isServiceUnavailable = signal(false);
  protected readonly liveAnnouncement = signal('');

  protected readonly pickupCountries = computed<readonly StorefrontCountryDto[]>(() => {
    const allowed = new Set(
      (this.allowedCountries() ?? []).map((code) => code.trim().toUpperCase()),
    );
    const isAllowed = (code: string) =>
      SUPPORTED_PICKUP_COUNTRIES.has(code) && (allowed.size === 0 || allowed.has(code));
    const filtered = this.countries().filter((c) => isAllowed(c.code));
    if (filtered.length > 0) {
      return filtered;
    }
    return FALLBACK_PICKUP_COUNTRIES.filter((c) => isAllowed(c.code));
  });

  private initializedDefaults = false;
  private lastMethodKey = '';
  /** Generation of the search context: a response from an older context is ignored. */
  private searchGeneration = 0;

  constructor() {
    effect(() => {
      const initialCountry = this.initialCountry().trim().toUpperCase();
      const initialPostcode = this.initialPostcode().trim();
      if (!this.initializedDefaults) {
        this.initializedDefaults = true;
        if (SUPPORTED_PICKUP_COUNTRIES.has(initialCountry)) {
          this.countryCode.set(initialCountry);
        }
        if (initialPostcode) {
          this.postcode.set(initialPostcode);
        }
      }
    });

    effect(() => {
      const key = `${this.carrierCode()}:${this.methodCode()}`;
      if (this.lastMethodKey && this.lastMethodKey !== key) {
        this.invalidateSearch();
        this.changingPoint.set(false);
        // The last announcement names a point of the method just left.
        this.liveAnnouncement.set('');
      }
      this.lastMethodKey = key;
    });

    // Keep the selected country inside the countries the active rate can serve.
    effect(() => {
      const options = this.pickupCountries();
      const current = this.countryCode();
      if (options.length > 0 && !options.some((c) => c.code === current)) {
        this.countryCode.set(options[0].code);
        this.invalidateSearch();
      }
    });
  }

  /** Drops results, staged point and pending responses of the previous search context. */
  private invalidateSearch(): void {
    this.searchGeneration++;
    this.results.set([]);
    this.stagedPointId.set(null);
    this.hasSearched.set(false);
    this.searching.set(false);
    this.searchError.set(null);
    this.isServiceUnavailable.set(false);
  }

  protected onCountryChange(value: string): void {
    const next = value.trim().toUpperCase();
    if (next !== this.countryCode()) {
      this.countryCode.set(next);
      this.invalidateSearch();
    }
    this.postcodeError.set(null);
  }

  protected onPostcodeInput(value: string): void {
    const changed =
      normalizePickupPostcode(this.countryCode(), value) !==
      normalizePickupPostcode(this.countryCode(), this.postcode());
    this.postcode.set(value);
    this.postcodeError.set(null);
    if (changed && (this.hasSearched() || this.searching() || this.results().length > 0)) {
      this.invalidateSearch();
    }
  }

  protected onEnterSearch(event: Event): void {
    event.preventDefault();
    void this.search();
  }

  protected openSearch(): void {
    this.changingPoint.set(true);
    this.searchError.set(null);
    const snap = this.currentSnapshot();
    this.stagedPointId.set(snap ? snap.point_id : null);
    setTimeout(() => this.postcodeInput()?.nativeElement.focus());
  }

  protected isPointSelected(point: PickupPointSearchItemDto): boolean {
    const snap = this.currentSnapshot();
    return !!snap && snap.point_id === point.id && snap.country_code === point.country_code;
  }

  protected isPointChecked(point: PickupPointSearchItemDto): boolean {
    const staged = this.stagedPointId();
    if (staged !== null) {
      return staged === point.id;
    }
    return this.isPointSelected(point);
  }

  protected stagePoint(point: PickupPointSearchItemDto): void {
    this.stagedPointId.set(point.id);
    this.searchError.set(null);
  }

  protected onEnterConfirm(event: Event): void {
    event.preventDefault();
    void this.confirmSelection();
  }

  protected async confirmSelection(): Promise<void> {
    const point = this.stagedPoint();
    if (!point) return;
    await this.selectPoint(point);
  }

  async search(): Promise<void> {
    if (this.methodChanging()) {
      return;
    }
    const country = this.countryCode().trim().toUpperCase();
    const rawPostcode = this.postcode().trim();
    const validationErr = validatePickupPostcode(country, rawPostcode);
    if (validationErr) {
      this.postcodeError.set(validationErr);
      this.liveAnnouncement.set(validationErr);
      this.postcodeInput()?.nativeElement.focus();
      return;
    }

    this.postcodeError.set(null);
    this.searchError.set(null);
    this.isServiceUnavailable.set(false);
    this.results.set([]);
    this.stagedPointId.set(null);
    this.searching.set(true);
    this.liveAnnouncement.set('Recherche des points relais en cours…');
    const generation = ++this.searchGeneration;

    try {
      const response = await this.cartState.searchPickupPoints({
        carrier: this.carrierCode(),
        method: this.methodCode(),
        country,
        postcode: normalizePickupPostcode(country, rawPostcode),
      });
      if (generation !== this.searchGeneration) {
        return; // country, postcode or method changed meanwhile: stale response
      }
      this.hasSearched.set(true);
      this.results.set(response.points);
      const preselected = response.points.find((p) => this.isPointSelected(p));
      this.stagedPointId.set(preselected?.id ?? null);
      if (response.points.length === 0) {
        this.liveAnnouncement.set(`Aucun point relais trouvé près de ${response.postcode}.`);
      } else {
        const count = response.points.length;
        this.liveAnnouncement.set(
          `${count} point${count > 1 ? 's' : ''} relais trouvé${count > 1 ? 's' : ''} près de ${response.postcode}.`,
        );
        setTimeout(() => this.resultsHeading()?.nativeElement.focus());
      }
    } catch (err) {
      if (generation !== this.searchGeneration) {
        return;
      }
      const problem = problemOf(err);
      const unavailable = problem?.code === 'pickup_search_unavailable' || problem?.status === 503;
      this.isServiceUnavailable.set(unavailable);
      const msg = problemMessage(
        err,
        'La recherche de points relais est momentanément indisponible. Réessayez, ou choisissez un autre mode de livraison s’il y en a un.',
      );
      this.searchError.set(msg);
      this.results.set([]);
      this.liveAnnouncement.set(msg);
      if (unavailable) {
        this.searchUnavailable.emit();
      }
    } finally {
      if (generation === this.searchGeneration) {
        this.searching.set(false);
      }
    }
  }

  protected async selectPoint(point: PickupPointSearchItemDto): Promise<void> {
    if (this.selecting() || this.methodChanging()) {
      return;
    }
    this.selecting.set(true);
    this.selectingChange.emit(true);
    this.searchError.set(null);
    this.isServiceUnavailable.set(false);
    this.liveAnnouncement.set(`Sélection du point relais ${point.name} en cours…`);

    try {
      const cart = await this.cartState.selectShipping(
        this.carrierCode(),
        this.methodCode(),
        point.id,
        point.country_code,
      );
      const snap = cart.pickup_point_snapshot ?? null;
      if (snap) {
        this.changingPoint.set(false);
        this.stagedPointId.set(null);
        this.liveAnnouncement.set(`Point relais sélectionné : ${snap.name}.`);
        this.pointSelected.emit(snap);
        setTimeout(() => this.selectedSummary()?.nativeElement.focus());
      }
    } catch (err) {
      const problem = problemOf(err);
      const unavailable = problem?.code === 'pickup_search_unavailable' || problem?.status === 503;
      this.isServiceUnavailable.set(unavailable);
      const msg = problemMessage(
        err,
        'Ce point relais n’est pas disponible pour votre commande. Choisissez-en un autre.',
      );
      this.searchError.set(msg);
      this.liveAnnouncement.set(msg);
      if (unavailable) {
        this.searchUnavailable.emit();
      }
    } finally {
      this.selecting.set(false);
      this.selectingChange.emit(false);
    }
  }
}
