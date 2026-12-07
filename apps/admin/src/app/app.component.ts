import { Component, computed, effect, inject } from '@angular/core';
import { MatButtonModule } from '@angular/material/button';
import { MatToolbarModule } from '@angular/material/toolbar';
import { RouterLink, RouterLinkActive, RouterOutlet } from '@angular/router';
import {
  ADMIN_NAV_ROUTES,
  DEFAULT_ADMIN_NAV_GROUP,
  type AdminNavRouteExtension,
  flattenAdminExtensions,
} from '@gelyan/admin-sdk';

import { AdminAuthService } from './core/admin-auth.service';
import { AdminScopeService } from './core/admin-scope.service';

@Component({
  selector: 'gelyan-admin-root',
  imports: [MatToolbarModule, MatButtonModule, RouterLink, RouterLinkActive, RouterOutlet],
  template: `
    <mat-toolbar class="gelyan-admin-toolbar flex flex-wrap items-center justify-between gap-4 px-6">
      <div class="flex items-center gap-6">
        <a routerLink="/orders" class="text-lg font-bold tracking-tight text-inherit no-underline">
          Gelyan Admin
        </a>
        @if (auth.isAuthenticated()) {
          <nav aria-label="Navigation administration" class="flex flex-wrap items-center gap-1">
            <a mat-button routerLink="/orders" routerLinkActive="bg-white/15">Commandes</a>
            <a mat-button routerLink="/products" routerLinkActive="bg-white/15">Produits</a>
            <a mat-button routerLink="/categories" routerLinkActive="bg-white/15">Catégories</a>
            <a mat-button routerLink="/attributes" routerLinkActive="bg-white/15">Attributs</a>
            <a mat-button routerLink="/taxes" routerLinkActive="bg-white/15">TVA &amp; OSS</a>
            <a mat-button routerLink="/settings" routerLinkActive="bg-white/15">Paramètres</a>
            @for (ext of customNavRoutes(); track ext.id) {
              <a [attr.data-nav-group]="ext.group" mat-button [routerLink]="ext.path" routerLinkActive="bg-white/15">
                {{ ext.label }}
              </a>
            }
          </nav>
        }
      </div>

      @if (auth.isAuthenticated()) {
        <div class="flex flex-wrap items-center gap-3">
          <label for="admin-scope-selector" class="sr-only">Sélecteur de scope</label>
          <select
            id="admin-scope-selector"
            aria-label="Scope actif"
            [value]="scopeService.selectedScope().key"
            (change)="scopeService.selectScopeKey($any($event.target).value)"
            class="rounded border border-white/30 bg-white/15 px-2.5 py-1.5 text-xs font-medium text-white"
          >
            @for (opt of scopeService.options(); track opt.key) {
              <option [value]="opt.key" class="text-slate-900">{{ opt.label }}</option>
            }
          </select>

          @if (auth.admin(); as admin) {
            <span class="hidden text-xs text-white/90 sm:inline">
              {{ admin.first_name }} {{ admin.last_name }} ({{ admin.role_code }})
            </span>
          }

          <button mat-stroked-button type="button" class="text-white!" (click)="onLogout()">
            Déconnexion
          </button>
        </div>
      }
    </mat-toolbar>

    <main class="mx-auto max-w-6xl px-6 py-8">
      <router-outlet />
    </main>
  `,
})
export class AppComponent {
  protected readonly auth = inject(AdminAuthService);
  protected readonly scopeService = inject(AdminScopeService);
  private readonly navGroups = inject(ADMIN_NAV_ROUTES, { optional: true }) as
    | readonly (readonly AdminNavRouteExtension[])[]
    | null;

  protected readonly customNavRoutes = computed(() =>
    flattenAdminExtensions(this.navGroups).map((route) => ({
      ...route,
      group: route.group ?? DEFAULT_ADMIN_NAV_GROUP,
    })),
  );

  constructor() {
    effect(() => {
      if (this.auth.isAuthenticated()) {
        void this.scopeService.loadScopes();
      } else {
        this.scopeService.reset();
      }
    });
  }

  protected async onLogout(): Promise<void> {
    this.scopeService.reset();
    await this.auth.logout();
  }
}
