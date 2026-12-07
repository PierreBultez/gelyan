import { HttpErrorResponse } from '@angular/common/http';
import { Component, inject, signal } from '@angular/core';
import { email, FormField, FormRoot, form, required } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { MatCardModule } from '@angular/material/card';
import { Router } from '@angular/router';

import { AdminAuthService } from '../core/admin-auth.service';
import { AdminScopeService } from '../core/admin-scope.service';

interface AdminLoginModel {
  email: string;
  password: string;
}

@Component({
  selector: 'gelyan-admin-login-page',
  imports: [FormRoot, FormField, MatButtonModule, MatCardModule],
  template: `
    <section aria-labelledby="login-heading" class="mx-auto mt-12 max-w-md">
      <mat-card appearance="outlined">
        <mat-card-header>
          <mat-card-title id="login-heading" class="text-xl font-bold text-slate-950">
            Connexion Gelyan Admin
          </mat-card-title>
          <mat-card-subtitle>
            Authentification sécurisée par session PostgreSQL HttpOnly et protection anti-CSRF.
          </mat-card-subtitle>
        </mat-card-header>

        <mat-card-content class="mt-6">
          @if (errorMessage()) {
            <div
              role="alert"
              class="mb-4 rounded-lg border border-red-200 bg-red-50 p-3 text-sm text-red-900"
            >
              {{ errorMessage() }}
            </div>
          }

          <form [formRoot]="loginForm" class="space-y-4">
            <div>
              <label for="admin-email" class="block text-sm font-medium text-slate-700">
                Adresse e-mail *
              </label>
              <input
                id="admin-email"
                type="email"
                autocomplete="username"
                [formField]="loginForm.email"
                placeholder="admin@example.com"
                class="mt-1 w-full rounded border border-slate-300 px-3 py-2 text-sm"
              />
            </div>

            <div>
              <label for="admin-password" class="block text-sm font-medium text-slate-700">
                Mot de passe *
              </label>
              <input
                id="admin-password"
                type="password"
                autocomplete="current-password"
                [formField]="loginForm.password"
                class="mt-1 w-full rounded border border-slate-300 px-3 py-2 text-sm"
              />
            </div>

            <button
              mat-flat-button
              color="primary"
              type="submit"
              class="w-full"
              [disabled]="busy() || loginForm().invalid()"
            >
              @if (busy()) {
                Connexion en cours…
              } @else {
                Se connecter
              }
            </button>
          </form>
        </mat-card-content>
      </mat-card>
    </section>
  `,
})
export class LoginPageComponent {
  private readonly auth = inject(AdminAuthService);
  private readonly scopes = inject(AdminScopeService);
  private readonly router = inject(Router);

  protected readonly busy = signal(false);
  protected readonly errorMessage = signal<string | null>(null);

  protected readonly loginModel = signal<AdminLoginModel>({
    email: '',
    password: '',
  });

  protected readonly loginForm = form(
    this.loginModel,
    (schemaPath) => {
      required(schemaPath.email);
      email(schemaPath.email);
      required(schemaPath.password);
    },
    {
      submission: {
        action: async () => {
          await this.submitLogin();
        },
      },
    },
  );

  private async submitLogin(): Promise<void> {
    this.busy.set(true);
    this.errorMessage.set(null);

    try {
      const { email: adminEmail, password } = this.loginModel();
      await this.auth.login(adminEmail.trim(), password);
      await this.scopes.loadScopes(true);
      await this.router.navigate(['/dashboard']);
    } catch (err) {
      if (err instanceof HttpErrorResponse) {
        if (err.status === 429) {
          this.errorMessage.set(
            String(
              err.error?.detail ??
                'Trop de tentatives de connexion depuis votre adresse. Réessayez dans une minute.',
            ),
          );
        } else if (err.status === 401) {
          this.errorMessage.set(
            'Identifiants invalides ou compte temporairement verrouillé après plusieurs échecs. Vérifiez vos identifiants ou réessayez dans 15 minutes.',
          );
        } else if (err.error?.detail) {
          this.errorMessage.set(String(err.error.detail));
        } else {
          this.errorMessage.set('Échec de la connexion au serveur Gelyan.');
        }
      } else {
        this.errorMessage.set('Échec de la connexion au serveur Gelyan.');
      }
    } finally {
      this.busy.set(false);
    }
  }
}
