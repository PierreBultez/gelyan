import { TestBed } from '@angular/core/testing';

import { AdminAlertComponent } from './admin-alert.component';
import { AdminIconComponent } from './admin-icon.component';
import { AdminSaveBarComponent } from './admin-save-bar.component';
import { AdminStatusBadgeComponent } from './admin-status-badge.component';

describe('Admin shared UI components', () => {
  it('renders a badge as text + dot with its family', () => {
    const fixture = TestBed.createComponent(AdminStatusBadgeComponent);
    fixture.componentRef.setInput('label', 'Virement attendu');
    fixture.componentRef.setInput('family', 'todo');
    fixture.detectChanges();
    const badge = fixture.nativeElement.querySelector('[data-family]') as HTMLElement;
    expect(badge.textContent?.trim()).toBe('Virement attendu');
    expect(badge.dataset['family']).toBe('todo');
  });

  it('uses role="alert" for danger and role="status" otherwise', () => {
    const fixture = TestBed.createComponent(AdminAlertComponent);
    fixture.componentRef.setInput('title', 'Mode démo actif');
    fixture.detectChanges();
    expect(fixture.nativeElement.querySelector('[role="status"]')).not.toBeNull();
    expect(fixture.nativeElement.textContent).toContain('Mode démo actif');
    fixture.componentRef.setInput('family', 'danger');
    fixture.detectChanges();
    expect(fixture.nativeElement.querySelector('[role="alert"]')).not.toBeNull();
  });

  it('renders decorative icons hidden from assistive technologies', () => {
    const fixture = TestBed.createComponent(AdminIconComponent);
    fixture.componentRef.setInput('name', 'orders');
    fixture.detectChanges();
    const svg = fixture.nativeElement.querySelector('svg') as SVGElement;
    expect(svg.getAttribute('aria-hidden')).toBe('true');
    expect(svg.querySelectorAll('path').length).toBe(3);
  });

  it('shows the save bar only with pending changes and emits save / discard', () => {
    const fixture = TestBed.createComponent(AdminSaveBarComponent);
    fixture.componentRef.setInput('count', 0);
    fixture.detectChanges();
    expect(fixture.nativeElement.querySelector('[role="region"]')).toBeNull();

    const saved = vi.fn();
    const discarded = vi.fn();
    fixture.componentInstance.save.subscribe(saved);
    fixture.componentInstance.discard.subscribe(discarded);
    fixture.componentRef.setInput('count', 2);
    fixture.detectChanges();
    const region = fixture.nativeElement.querySelector('[role="region"]') as HTMLElement;
    expect(region.getAttribute('aria-label')).toBe('Modifications non enregistrées');
    expect(region.querySelector('[aria-live="polite"]')?.textContent).toContain(
      '2 modifications non enregistrées',
    );
    const [cancel, save] = Array.from(region.querySelectorAll('button'));
    cancel.click();
    save.click();
    expect(discarded).toHaveBeenCalledTimes(1);
    expect(saved).toHaveBeenCalledTimes(1);
  });
});
