import { HttpErrorResponse } from '@angular/common/http';
import { Component, computed, effect, inject, signal } from '@angular/core';
import { MatButtonModule } from '@angular/material/button';
import { GelyanAPIService, getAdminTermsResource } from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { AdminAuthService } from '../core/admin-auth.service';
import { AdminScopeService } from '../core/admin-scope.service';
import { formatAdminDateTime } from '../core/admin-dates';
import { ConfirmActionService } from '../core/confirm-action.service';

/** « Contenu › Conditions générales de vente » (P1.4g): plain text or deployment read-only. */
@Component({
  selector: 'gelyan-admin-content-terms',
  imports: [MatButtonModule],
  template: `
    <section class="space-y-5" aria-labelledby="terms-admin-title">
      <header class="space-y-1">
        <h1 id="terms-admin-title" class="text-2xl font-semibold">Conditions générales de vente</h1>
        <p class="text-sm text-text-muted">
          Texte brut. La publication enregistre une nouvelle version immuable dans les pièces contractuelles,
          avec le bloc médiateur ajouté par Gelyan, dans la même transaction que la page CMS.
        </p>
      </header>
      @if (!store()) {
        <p role="status">Choisissez une boutique dans le sélecteur pour gérer ses conditions de vente.</p>
      } @else if (terms.error()) {
        <p role="alert">Les conditions de vente sont indisponibles.</p>
        <button mat-button type="button" (click)="terms.reload()">Réessayer</button>
      } @else if (terms.hasValue()) {
        @let t = terms.value();
        <p class="text-sm text-text-muted">
          Version courante : <strong>{{ t.version ?? 'aucune' }}</strong>
          @if (t.published_at) { · publiée le {{ dateTime(t.published_at) }} }
        </p>
        @if (t.read_only || t.managed_by_deployment) {
          <section class="rounded-lg border border-line bg-panel p-4" aria-labelledby="terms-readonly-title" data-testid="terms-readonly">
            <h2 id="terms-readonly-title" class="font-semibold">Conditions gérées par la configuration du serveur</h2>
            <p class="mt-1 text-sm text-text-muted">
              GELYAN_TERMS_VERSION est défini : la publication depuis l’Admin est refusée. Retirez la variable
              pour reprendre la main, à partir de la dernière version enregistrée.
            </p>
            <div class="mt-3 whitespace-pre-wrap text-sm">{{ t.frozen_text ?? 'Aucun texte enregistré.' }}</div>
          </section>
        } @else if (canWrite()) {
          <div class="grid gap-4 rounded-lg border border-line bg-surface p-4">
            <label class="grid gap-1">
              <span class="text-sm">Libellé de version</span>
              <input class="min-h-11 rounded-md border border-control bg-surface px-3" [value]="version()" (input)="version.set($any($event.target).value)" autocomplete="off" maxlength="100" />
              <span class="text-xs text-text-muted">Un nouveau libellé est obligatoire pour un nouveau texte (par exemple cgv-2027-01).</span>
            </label>
            <label class="grid gap-1">
              <span class="text-sm">Texte des conditions (texte brut)</span>
              <textarea class="min-h-96 rounded-md border border-control bg-surface p-3 font-mono text-sm" rows="18" [value]="text()" (input)="text.set($any($event.target).value)"></textarea>
            </label>
            @if (error()) { <p role="alert" class="text-danger-ink">{{ error() }}</p> }
            @if (message()) { <p role="status" class="text-done-ink" data-testid="terms-message">{{ message() }}</p> }
            <div class="flex flex-wrap gap-2">
              <button mat-flat-button type="button" [disabled]="busy()" (click)="publish()">Publier la version</button>
              <a mat-button [href]="storefrontUrl()" target="_blank" rel="noreferrer">Voir la page boutique</a>
            </div>
          </div>
        } @else {
          <p class="text-sm text-text-muted">Votre rôle permet de consulter les conditions, pas de les publier.</p>
          <div class="whitespace-pre-wrap rounded-lg border border-line bg-surface p-4 text-sm">{{ t.frozen_text ?? 'Aucun texte enregistré.' }}</div>
        }
      } @else {
        <p role="status">Chargement des conditions de vente…</p>
      }
    </section>
  `,
})
export class ContentTermsPageComponent {
  private readonly api = inject(GelyanAPIService);
  private readonly scope = inject(AdminScopeService);
  private readonly auth = inject(AdminAuthService);
  private readonly confirm = inject(ConfirmActionService);
  protected readonly canWrite = this.auth.canWriteConfig;
  protected readonly store = this.scope.activeStore;
  protected readonly dateTime = formatAdminDateTime;
  protected readonly terms = getAdminTermsResource(
    computed(() => {
      const store = this.store();
      return store ? { store_id: store.id } : undefined;
    }),
  );
  protected readonly version = signal('');
  protected readonly text = signal('');
  protected readonly busy = signal(false);
  protected readonly storefrontUrl = computed(() => {
    const base = this.store()?.base_url ?? '';
    return `${base.replace(/\/+$/, '')}/legal/cgv`;
  });
  protected readonly error = signal('');
  protected readonly message = signal('');
  private loadedKey = '';

  constructor() {
    effect(() => {
      if (!this.terms.hasValue()) return;
      const t = this.terms.value();
      const key = `${this.store()?.id ?? ''}:${t.version ?? ''}:${t.frozen_text ?? ''}`;
      if (key === this.loadedKey) return;
      this.loadedKey = key;
      this.version.set(t.version ?? '');
      this.text.set(t.text ?? '');
    });
  }

  protected async publish(): Promise<void> {
    const store = this.store();
    if (!store || this.busy()) return;
    this.error.set('');
    this.message.set('');
    if (!this.version().trim()) {
      this.error.set('Le libellé de version est obligatoire.');
      return;
    }
    if (!this.text().trim()) {
      this.error.set('Le texte des conditions est obligatoire.');
      return;
    }
    const confirmed = await this.confirm.confirm({
      title: 'Publier ces conditions de vente ?',
      message: 'Une nouvelle version immuable est enregistrée et devient immédiatement la version exigée au paiement. Un acheteur resté sur l’ancienne version devra recharger la boutique.',
      confirmLabel: 'Publier',
    });
    if (!confirmed) return;
    this.busy.set(true);
    try {
      const published = await firstValueFrom(this.api.publishAdminTerms({
        store_id: store.id,
        version: this.version().trim(),
        text: this.text(),
      }));
      this.message.set(`Version ${published.version} publiée et figée pour les prochaines commandes.`);
      this.loadedKey = '';
      this.terms.reload();
    } catch (error) {
      if (error instanceof HttpErrorResponse) {
        const type = String((error.error as { type?: string } | null)?.type ?? '');
        if (error.status === 409 && type.endsWith('terms_managed_by_deployment')) {
          this.error.set('Conditions gérées par la configuration du serveur : la publication est refusée.');
        } else if (error.status === 409 && type.endsWith('terms_mediator_not_configured')) {
          this.error.set('Le médiateur de la consommation n’est pas configuré sur ce serveur.');
        } else if (error.status === 409) {
          this.error.set('Ce libellé de version existe déjà avec un texte différent. Choisissez un nouveau libellé.');
        } else if (error.status === 422) {
          this.error.set('Vérifiez le libellé de version et le texte saisi.');
        } else {
          this.error.set('La publication a échoué. Réessayez dans un instant.');
        }
      } else {
        this.error.set('La publication a échoué. Réessayez dans un instant.');
      }
    } finally {
      this.busy.set(false);
    }
  }
}
