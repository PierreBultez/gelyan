import { TestBed } from '@angular/core/testing';
import { MAT_DIALOG_DATA } from '@angular/material/dialog';

import { OrderContractDialogComponent } from './order-contract-dialog.component';

describe('OrderContractDialogComponent (README §6.3)', () => {
  it('renders the snapshot as a definition list in a keyboard-scrollable region, never raw JSON', async () => {
    await TestBed.configureTestingModule({
      imports: [OrderContractDialogComponent],
      providers: [
        {
          provide: MAT_DIALOG_DATA,
          useValue: [
            { label: 'Version des CGV', value: '2026-01' },
            { label: 'Total TTC', value: '95,80 €' },
          ],
        },
      ],
    }).compileComponents();
    const fixture = TestBed.createComponent(OrderContractDialogComponent);
    fixture.detectChanges();
    const host = fixture.nativeElement as HTMLElement;
    expect(host.querySelector('h2')?.textContent).toBe('Instantané contractuel');
    const content = host.querySelector('mat-dialog-content') as HTMLElement;
    expect(content.getAttribute('tabindex')).toBe('0');
    expect(content.getAttribute('role')).toBe('region');
    expect(content.getAttribute('aria-label')).toBe("Détail de l'instantané contractuel");
    expect([...host.querySelectorAll('dt')].map((dt) => dt.textContent)).toEqual(['Version des CGV', 'Total TTC']);
    expect(host.querySelectorAll('dd')[1].textContent).toBe('95,80 €');
    expect(host.querySelector('pre')).toBeNull();
    expect(host.textContent).not.toContain('{');
  });
});
