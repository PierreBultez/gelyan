import { Component, computed, inject } from '@angular/core';
import { MatButtonModule } from '@angular/material/button';
import { RouterLink } from '@angular/router';
import { listAdminCmsPagesResource } from '@gelyan/sdk-angular';

import { AdminAuthService } from '../core/admin-auth.service';
import { AdminScopeService } from '../core/admin-scope.service';
import { formatAdminDate } from '../core/admin-dates';
import { cmsPageStatusLabel } from '../core/admin-status-labels';
import { AdminStatusBadgeComponent } from '../ui/admin-status-badge.component';

/** « Contenu › Pages » (P1.4g): system and free CRM pages with their current version. */
@Component({
  selector: 'gelyan-admin-content-pages',
  imports: [MatButtonModule, RouterLink, AdminStatusBadgeComponent],
  template: `
    <section class="space-y-4" aria-labelledby="cms-pages-title">
      <header class="flex flex-wrap items-end justify-between gap-3">
        <div class="space-y-1">
          <h1 id="cms-pages-title" class="text-2xl font-semibold">Pages</h1>
          <p class="text-sm text-text-muted">
            Pages légales et d’aide (bloc généré par Gelyan conservé) et pages libres. Chaque publication crée une version immuable.
          </p>
        </div>
        @if (canWrite()) {
          <a mat-flat-button routerLink="/content/pages/new">Nouvelle page</a>
        }
      </header>
      @if (!store()) {
        <p role="status">Choisissez une boutique dans le sélecteur pour afficher ses pages.</p>
      } @else if (pages.error()) {
        <p role="alert">La liste des pages est indisponible.</p>
        <button mat-button type="button" (click)="pages.reload()">Réessayer</button>
      } @else if (pages.hasValue()) {
        @let result = pages.value();
        @if (result.length) {
          <div class="overflow-x-auto rounded-lg border border-line bg-surface">
            <table class="w-full text-left text-sm">
              <caption class="sr-only">Pages de la boutique, {{ result.length }} au total</caption>
              <thead>
                <tr class="border-b border-line">
                  <th scope="col" class="p-3">Page</th>
                  <th scope="col" class="p-3">Statut</th>
                  <th scope="col" class="p-3">Version courante</th>
                  <th scope="col" class="p-3">Modifiée le</th>
                  <th scope="col" class="p-3">Auteur</th>
                  <th scope="col" class="p-3">Action</th>
                </tr>
              </thead>
              <tbody>
                @for (p of result; track p.id) {
                  @let state = status(p.status);
                  <tr class="border-b border-line last:border-0" data-testid="cms-page-row">
                    <th scope="row" class="p-3 font-semibold">
                      <span>{{ p.display_title }}</span>
                      <span class="block text-xs font-normal text-text-muted">
                        {{ p.slug ? '/' + p.slug : 'Sans adresse' }}
                        @if (p.is_system) { · Page système }
                        @if (p.noindex) { · Non indexée }
                      </span>
                    </th>
                    <td class="p-3"><gelyan-admin-status-badge [label]="state.label" [family]="state.family" /></td>
                    <td class="p-3">{{ p.display_version_number ? 'Version ' + p.display_version_number : '—' }}</td>
                    <td class="p-3">{{ date(p.current_published_at ?? p.last_modified_at) }}</td>
                    <td class="p-3">{{ p.last_author_name ?? '—' }}</td>
                    <td class="p-3">
                      @if (p.is_terms_page) {
                        <a mat-button class="min-h-11" routerLink="/content/terms">Conditions de vente</a>
                        <a mat-button class="min-h-11" [routerLink]="['/content/pages', p.id]">Réglages</a>
                      } @else {
                        <a mat-button class="min-h-11" [routerLink]="['/content/pages', p.id]">{{ canWrite() ? 'Modifier' : 'Consulter' }}</a>
                      }
                    </td>
                  </tr>
                }
              </tbody>
            </table>
          </div>
        } @else {
          <p role="status">Aucune page pour cette boutique.</p>
        }
      } @else {
        <p role="status">Chargement des pages…</p>
      }
    </section>
  `,
})
export class ContentPagesPageComponent {
  private readonly scope = inject(AdminScopeService);
  private readonly auth = inject(AdminAuthService);
  protected readonly canWrite = this.auth.canManageCms;
  protected readonly store = this.scope.activeStore;
  protected readonly date = formatAdminDate;
  protected readonly status = cmsPageStatusLabel;
  protected readonly pages = listAdminCmsPagesResource(
    computed(() => {
      const store = this.store();
      return store ? { store_id: store.id } : undefined;
    }),
  );
}
