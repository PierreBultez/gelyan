import { HttpErrorResponse } from '@angular/common/http';
import { TestBed } from '@angular/core/testing';
import { provideRouter, Router } from '@angular/router';

import { AdminAuthService } from '../core/admin-auth.service';
import { AdminScopeService } from '../core/admin-scope.service';
import { LoginPageComponent } from './login-page.component';

describe('LoginPageComponent', () => {
  let login: ReturnType<typeof vi.fn>;
  let loadScopes: ReturnType<typeof vi.fn>;
  let navigate: ReturnType<typeof vi.spyOn>;

  async function render() {
    login = vi.fn(async () => ({}));
    loadScopes = vi.fn(async () => undefined);
    await TestBed.configureTestingModule({
      imports: [LoginPageComponent],
      providers: [
        provideRouter([]),
        { provide: AdminAuthService, useValue: { login } },
        { provide: AdminScopeService, useValue: { loadScopes } },
      ],
    }).compileComponents();
    navigate = vi.spyOn(TestBed.inject(Router), 'navigate').mockResolvedValue(true);
    const fixture = TestBed.createComponent(LoginPageComponent);
    fixture.detectChanges();
    await fixture.whenStable();
    const host = fixture.nativeElement as HTMLElement;
    const email = host.querySelector<HTMLInputElement>('#admin-email')!;
    const password = host.querySelector<HTMLInputElement>('#admin-password')!;
    const submit = host.querySelector<HTMLButtonElement>('button[type="submit"]')!;
    const type = async (input: HTMLInputElement, value: string) => {
      input.value = value;
      input.dispatchEvent(new Event('input'));
      fixture.detectChanges();
      await fixture.whenStable();
    };
    const send = async () => {
      host.querySelector('form')!.dispatchEvent(new Event('submit', { cancelable: true }));
      fixture.detectChanges();
      await fixture.whenStable();
      await vi.waitFor(() => expect(submit.textContent).toContain('Se connecter'));
      fixture.detectChanges();
    };
    return { fixture, host, email, password, submit, type, send };
  }

  it('labels both fields and keeps « Se connecter » disabled until the Signal Form is valid', async () => {
    const { host, email, password, submit, type } = await render();
    expect(host.querySelector('h1')?.textContent?.trim()).toBe('Connexion Gelyan Admin');
    expect(host.querySelector('label[for="admin-email"]')?.textContent).toContain('Adresse e-mail');
    expect(host.querySelector('label[for="admin-password"]')?.textContent).toContain('Mot de passe');
    expect(email.autocomplete).toBe('username');
    expect(password.autocomplete).toBe('current-password');
    expect(submit.disabled).toBe(true);

    await type(email, 'pas-un-email');
    await type(password, 'secret');
    expect(submit.disabled).toBe(true);

    await type(email, 'owner@gelyan.local');
    expect(submit.disabled).toBe(false);
    await type(password, '');
    expect(submit.disabled).toBe(true);
    expect(login).not.toHaveBeenCalled();
  });

  it('signs in with a trimmed e-mail, reloads the scopes and opens the dashboard', async () => {
    const { host, email, password, type, send } = await render();
    await type(email, '  owner@gelyan.local ');
    await type(password, 'OwnerPassword!2026');
    await send();
    expect(login).toHaveBeenCalledWith('owner@gelyan.local', 'OwnerPassword!2026');
    expect(loadScopes).toHaveBeenCalledWith(true);
    expect(navigate).toHaveBeenCalledWith(['/dashboard']);
    expect(host.querySelector('[role="alert"]')).toBeNull();
  });

  it('explains wrong credentials in an alert without navigating', async () => {
    const { host, email, password, type, send } = await render();
    login.mockRejectedValueOnce(new HttpErrorResponse({ status: 401 }));
    await type(email, 'owner@gelyan.local');
    await type(password, 'mauvais');
    await send();
    const alert = host.querySelector('[role="alert"]');
    expect(alert?.textContent).toContain('Identifiants invalides');
    expect(alert?.textContent).toContain('15 minutes');
    expect(navigate).not.toHaveBeenCalled();
    expect(loadScopes).not.toHaveBeenCalled();
  });

  it('relays the per-IP lockout (429) detail, falls back to a French sentence, and clears the error on retry', async () => {
    const { host, email, password, type, send } = await render();
    await type(email, 'owner@gelyan.local');
    await type(password, 'mauvais');

    login.mockRejectedValueOnce(
      new HttpErrorResponse({ status: 429, error: { detail: 'Réessayez dans 42 secondes.' } }),
    );
    await send();
    expect(host.querySelector('[role="alert"]')?.textContent).toContain('Réessayez dans 42 secondes.');

    login.mockRejectedValueOnce(new HttpErrorResponse({ status: 429 }));
    await send();
    expect(host.querySelector('[role="alert"]')?.textContent).toContain('Trop de tentatives de connexion');

    login.mockRejectedValueOnce(new HttpErrorResponse({ status: 0 }));
    await send();
    expect(host.querySelector('[role="alert"]')?.textContent).toContain(
      'Échec de la connexion au serveur Gelyan.',
    );

    await send();
    expect(host.querySelector('[role="alert"]')).toBeNull();
    expect(navigate).toHaveBeenCalledWith(['/dashboard']);
  });
});
