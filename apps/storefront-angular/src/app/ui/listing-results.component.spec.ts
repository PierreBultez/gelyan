import { Component, signal } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import type { StorefrontListingDto } from '@gelyan/sdk-angular';

import { parseListingParams } from '../core/listing-url';
import { listingFixture } from '../testing/fixtures';
import { ListingResultsComponent, productCountLabel, resultsAnnouncement } from './listing-results.component';

describe('listing results labels', () => {
  it('agrees the count and the announcement in French', () => {
    expect(productCountLabel(0)).toBe('0 produit');
    expect(productCountLabel(1)).toBe('1 produit');
    expect(productCountLabel(2)).toBe('2 produits');
    expect(resultsAnnouncement(0)).toBe('Aucun produit trouvé');
    expect(resultsAnnouncement(1)).toBe('1 produit trouvé');
    expect(resultsAnnouncement(26)).toBe('26 produits trouvés');
  });
});

@Component({
  imports: [ListingResultsComponent],
  template: `
    <kp-listing-results [listing]="listing()" [state]="state()" />
    @if (listing()?.facets_unavailable) {
      <p data-testid="facets-unavailable">Filtres momentanément indisponibles</p>
    }
  `,
})
class ListingResultsHost {
  readonly listing = signal<StorefrontListingDto | null>(null);
  readonly state = signal(parseListingParams({}, []));
}

describe('ListingResultsComponent degraded fallback', () => {
  it('closes the open filter dialog and focuses the fallback alert (R2-015)', async () => {
    await TestBed.configureTestingModule({
      imports: [ListingResultsHost],
      providers: [provideRouter([])],
    }).compileComponents();
    const fixture = TestBed.createComponent(ListingResultsHost);
    fixture.componentInstance.listing.set(
      listingFixture({ items: [], total: 0 }) as unknown as StorefrontListingDto,
    );
    fixture.detectChanges();
    const open = fixture.nativeElement.querySelector(
      '[data-testid=open-filters]',
    ) as HTMLButtonElement;
    open.click();
    fixture.detectChanges();
    expect(document.querySelector('kp-listing-filter-dialog')).not.toBeNull();

    fixture.componentInstance.listing.set(
      listingFixture({
        items: [],
        total: 0,
        facets: [],
        facets_unavailable: true,
      }) as unknown as StorefrontListingDto,
    );
    fixture.detectChanges();
    await fixture.whenStable();
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(document.querySelector('kp-listing-filter-dialog')).toBeNull();
    const alert = fixture.nativeElement.querySelector(
      '[data-testid=facets-unavailable]',
    ) as HTMLElement;
    expect(alert).not.toBeNull();
    expect(document.activeElement).toBe(alert);
  });

  it('announces partial results even when the projection window hides the last card (R2-002)', async () => {
    await TestBed.configureTestingModule({
      imports: [ListingResultsHost],
      providers: [provideRouter([])],
    }).compileComponents();
    const fixture = TestBed.createComponent(ListingResultsHost);
    fixture.componentInstance.listing.set(
      listingFixture({
        items: [],
        total: 0,
        total_capped: true,
        facets: [],
      }) as unknown as StorefrontListingDto,
    );
    fixture.detectChanges();
    expect((fixture.nativeElement as HTMLElement).textContent).toContain(
      'Certains produits ne sont pas affichés',
    );
  });
});
