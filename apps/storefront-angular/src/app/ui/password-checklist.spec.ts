import { Component, signal } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { describe, expect, it } from 'vitest';

import { PasswordChecklistComponent } from './password-checklist.component';

@Component({
  imports: [PasswordChecklistComponent],
  template: `<kp-password-checklist for="pw" [password]="password()" [email]="email()" />`,
})
class HostComponent {
  readonly password = signal('');
  readonly email = signal<string | null>('lea.martin@example.test');
}

function met(el: HTMLElement): Record<string, string | null> {
  return Object.fromEntries(
    Array.from(el.querySelectorAll('[data-rule]')).map((li) => [li.getAttribute('data-rule'), li.getAttribute('data-met')]),
  );
}

describe('PasswordChecklistComponent', () => {
  it('updates every rule while typing and announces only the overall state', () => {
    const fixture = TestBed.createComponent(HostComponent);
    fixture.detectChanges();
    const el = fixture.nativeElement as HTMLElement;
    const status = el.querySelector('[role=status]')!;
    expect(el.querySelector('#pw-hint')).not.toBeNull();
    expect(met(el)).toEqual({ strength: 'false', length: 'false', email: 'false' });

    // A2 examples, typed one after the other without submitting.
    fixture.componentInstance.password.set('abc12345');
    fixture.detectChanges();
    expect(met(el)['strength']).toBe('false');
    expect(el.textContent).toContain('pas encore respecté');
    expect(status.textContent?.trim()).toBe('');

    fixture.componentInstance.password.set('motdepassesur');
    fixture.detectChanges();
    expect(met(el)).toEqual({ strength: 'true', length: 'true', email: 'true' });
    expect(status.textContent).toContain('respecte les règles vérifiables ici');

    fixture.componentInstance.password.set('Lea.Martin-2026');
    fixture.detectChanges();
    expect(met(el)).toEqual({ strength: 'true', length: 'true', email: 'false' });
    expect(status.textContent?.trim()).toBe('');
  });

  it('leaves the e-mail rule out until an address is known', () => {
    const fixture = TestBed.createComponent(HostComponent);
    fixture.componentInstance.email.set(null);
    fixture.detectChanges();
    expect(Object.keys(met(fixture.nativeElement))).toEqual(['strength', 'length']);
  });
});
