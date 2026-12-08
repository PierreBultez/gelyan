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
  it('gives every badge family its own token set and keeps the text visible', () => {
    const fixture = TestBed.createComponent(AdminStatusBadgeComponent);
    fixture.componentRef.setInput('label', 'Payée');
    const classes = new Set<string>();
    for (const family of ['todo', 'info', 'done', 'warn', 'danger', 'neutral'] as const) {
      fixture.componentRef.setInput('family', family);
      fixture.detectChanges();
      const badge = fixture.nativeElement.querySelector('[data-family]') as HTMLElement;
      expect(badge.dataset['family']).toBe(family);
      expect(badge.textContent?.trim()).toBe('Payée');
      expect(badge.querySelector('[aria-hidden="true"]')).not.toBeNull();
      classes.add(badge.className);
    }
    expect(classes.size).toBe(6);
  });

  it('keeps info, todo and warn alerts polite and shows the projected explanation', () => {
    const fixture = TestBed.createComponent(AdminAlertComponent);
    for (const family of ['info', 'todo', 'warn', 'neutral', 'done'] as const) {
      fixture.componentRef.setInput('family', family);
      fixture.detectChanges();
      const box = fixture.nativeElement.querySelector('[data-family]') as HTMLElement;
      expect(box.getAttribute('role')).toBe('status');
      expect(box.querySelector('svg')?.getAttribute('aria-hidden')).toBe('true');
    }
    expect(fixture.nativeElement.querySelector('p.font-semibold')).toBeNull();
  });

  it('renders shell and alert icons as decorative stroke paths', () => {
    const fixture = TestBed.createComponent(AdminIconComponent);
    for (const name of ['dashboard', 'logout', 'menu', 'close', 'info', 'alert', 'lock'] as const) {
      fixture.componentRef.setInput('name', name);
      fixture.detectChanges();
      const svg = fixture.nativeElement.querySelector('svg') as SVGElement;
      expect(svg.getAttribute('aria-hidden')).toBe('true');
      expect(svg.querySelectorAll('path').length).toBeGreaterThan(0);
    }
  });

  it('disables « Enregistrer » with a visible reason while invalid and both buttons while saving', () => {
    const fixture = TestBed.createComponent(AdminSaveBarComponent);
    fixture.componentRef.setInput('count', 1);
    fixture.componentRef.setInput('sections', 'Prix');
    fixture.componentRef.setInput('disabledReason', "Corrigez l'erreur avant d'enregistrer.");
    fixture.detectChanges();
    const region = fixture.nativeElement.querySelector('[role="region"]') as HTMLElement;
    const live = region.querySelector('[aria-live="polite"]') as HTMLElement;
    expect(live.textContent).toContain('1 modification non enregistrée');
    expect(live.textContent).toContain('Prix');
    expect(region.textContent).toContain("Corrigez l'erreur avant d'enregistrer.");
    let [cancel, save] = Array.from(region.querySelectorAll('button'));
    expect(save.disabled).toBe(true);
    expect(cancel.disabled).toBe(false);

    fixture.componentRef.setInput('disabledReason', '');
    fixture.componentRef.setInput('saving', true);
    fixture.detectChanges();
    [cancel, save] = Array.from(region.querySelectorAll('button'));
    expect(save.disabled).toBe(true);
    expect(cancel.disabled).toBe(true);

    fixture.componentRef.setInput('saving', false);
    fixture.detectChanges();
    const buttons = fixture.nativeElement.querySelectorAll('[role="region"] button') as NodeListOf<HTMLButtonElement>;
    expect(buttons[1].disabled).toBe(false);
  });
});
