import { Clipboard } from '@angular/cdk/clipboard';
import { DOCUMENT } from '@angular/common';
import { Component, computed, inject, input, linkedSignal, output, signal } from '@angular/core';
import { FormField, FormRoot, email, form, required } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { MatDialog } from '@angular/material/dialog';
import { MatFormFieldModule } from '@angular/material/form-field';
import { MatInputModule } from '@angular/material/input';
import { MatSnackBar } from '@angular/material/snack-bar';
import { GelyanAPIService, type KulamailConnectionDto, type KulamailDomainDto } from '@gelyan/sdk-angular';
import { type Observable, firstValueFrom } from 'rxjs';

import { formatAdminDateTime } from '../../core/admin-dates';
import { adminProblemCode, translateAdminApiError } from '../../core/admin-error';
import { type AdminStatusLabel, mailFailureCodeLabel } from '../../core/admin-status-labels';
import { ConfirmActionService } from '../../core/confirm-action.service';
import { AdminAlertComponent } from '../../ui/admin-alert.component';
import { AdminStatusBadgeComponent } from '../../ui/admin-status-badge.component';
import {
  SettingsSecretDialogComponent,
  type SettingsSecretDialogData,
} from './settings-secret-dialog.component';

const DOMAIN_LABELS: Readonly<Record<string, AdminStatusLabel>> = {
  verified: { label: 'Vérifié', family: 'done' },
  pending: { label: 'Vérification en attente', family: 'todo' },
  failed: { label: 'Vérification échouée', family: 'danger' },
  missing: { label: 'À ajouter dans KulaMail', family: 'warn' },
};

/** Une connexion : clés, domaine, test, webhook puis activation. */
@Component({
  selector: 'gelyan-kulamail-connection',
  imports: [
    AdminAlertComponent,
    AdminStatusBadgeComponent,
    FormField,
    FormRoot,
    MatButtonModule,
    MatFormFieldModule,
    MatInputModule,
  ],
  templateUrl: './kulamail-connection.component.html',
})
export class KulamailConnectionComponent {
  readonly connection = input.required<KulamailConnectionDto>();
  /** Active connection of the same legal entity, retired by an activation of this one. */
  readonly replaced = input<KulamailConnectionDto | null>(null);
  /** False for a shop open to customers. */
  readonly testSpacesAllowed = input(false);
  readonly changed = output<void>();

  private readonly api = inject(GelyanAPIService);
  private readonly dialog = inject(MatDialog);
  private readonly confirm = inject(ConfirmActionService);
  private readonly clipboard = inject(Clipboard);
  private readonly snackbar = inject(MatSnackBar);

  protected readonly busy = signal(false);
  protected readonly error = signal('');
  protected readonly domains = signal<readonly KulamailDomainDto[] | null>(null);
  protected readonly date = formatAdminDateTime;
  protected readonly failureLabel = mailFailureCodeLabel;
  protected readonly testMode = computed(() => this.connection().mode === 'test');

  private readonly currentOrigin = inject(DOCUMENT).location.origin;
  private readonly registeredOrigin = computed(() => this.connection().callback_origin);
  // Only another registered address replaces the typed one: a refresh of the connection must not.
  private readonly originModel = linkedSignal({
    source: this.registeredOrigin,
    computation: (registered) => ({ origin: registered ?? this.currentOrigin }),
  });
  protected readonly originForm = form(this.originModel);
  protected readonly callbackUrl = computed(
    () => `${this.originModel().origin.trim().replace(/\/+$/, '')}${this.connection().callback_path}`,
  );

  private readonly testModel = linkedSignal<
    KulamailConnectionDto['senders'],
    { store: string; sender: string; recipient: string }
  >({
    source: () => this.connection().senders,
    computation: (senders, previous) => {
      const kept = senders.some((sender) => sender.store_id === previous?.value.store);
      return {
        store: kept ? previous!.value.store : (senders[0]?.store_id ?? ''),
        // A sender typed for a store that is gone must not be tested for another one.
        sender: kept ? previous!.value.sender : '',
        recipient: previous?.value.recipient ?? '',
      };
    },
  });
  protected readonly testForm = form(
    this.testModel,
    (path) => {
      required(path.recipient, {
        when: () => !this.testMode(),
        message: 'Indiquez une boîte de réception que vous contrôlez.',
      });
      email(path.sender, { message: 'Saisissez une adresse e-mail valide.' });
      email(path.recipient, { message: 'Saisissez une adresse e-mail valide.' });
    },
    { submission: { action: async () => this.test() } },
  );

  protected domainLabel(status: string): AdminStatusLabel {
    return DOMAIN_LABELS[status] ?? { label: 'État inconnu', family: 'neutral' };
  }

  protected copyUrl(): void {
    this.snackbar.open(
      this.clipboard.copy(this.callbackUrl()) ? 'Adresse du webhook copiée.' : 'Impossible de copier l’adresse.',
      'Fermer',
      { duration: 4000 },
    );
  }

  protected async replaceSendKey(): Promise<void> {
    const key = await this.askSecret({
      label: 'clé d’envoi',
      action: 'Remplacer',
      message: 'La clé actuelle reste utilisée jusqu’à ce que chaque expéditeur en service ait réussi un test avec la nouvelle.',
    });
    if (key) {
      await this.run(
        () => this.api.replaceAdminKulamailSendKey(this.connection().id, { key }),
        'Nouvelle clé enregistrée. Testez chaque expéditeur en service pour l’utiliser.',
      );
    }
  }

  protected async setFullKey(): Promise<void> {
    const key = await this.askSecret({
      label: 'clé à droits étendus',
      action: this.connection().full_key_stored ? 'Remplacer' : 'Ajouter',
      message:
        'Cette clé sert à vérifier le domaine, créer le webhook et relever les statuts. Elle n’envoie aucun e-mail.',
    });
    if (key) {
      await this.run(
        () => this.api.setAdminKulamailFullKey(this.connection().id, { key }),
        'Clé à droits étendus enregistrée.',
      );
    }
  }

  protected async removeFullKey(): Promise<void> {
    if (
      await this.confirm.confirm({
        title: 'Retirer la clé à droits étendus ?',
        message:
          'Les envois continuent. Vous devrez vérifier vous-même les statuts incertains dans KulaMail.',
        confirmLabel: 'Retirer la clé',
        destructive: true,
      })
    ) {
      await this.run(
        () => this.api.setAdminKulamailFullKey(this.connection().id, { key: null }),
        'Clé à droits étendus retirée.',
      );
    }
  }

  protected async setWebhookSecret(): Promise<void> {
    const secret = await this.askSecret({
      label: 'secret du webhook',
      action: this.connection().webhook_secret_stored ? 'Remplacer' : 'Ajouter',
      message: 'KulaMail affiche ce secret une seule fois, à la création du webhook. Il commence par « whsec_ ».',
    });
    if (secret) {
      await this.run(
        () => this.api.setAdminKulamailWebhookSecret(this.connection().id, { secret }),
        'Secret enregistré. Envoyez un test pour vérifier le retour signé.',
      );
    }
  }

  protected async registerWebhook(): Promise<void> {
    const create = (replace_address: boolean) => () =>
      this.api.registerAdminKulamailWebhook(this.connection().id, {
        public_origin: this.originModel().origin.trim(),
        replace_address,
      });
    const done = 'Webhook prêt chez KulaMail. Envoyez un test pour vérifier le retour signé.';
    const refused = await this.run(create(false), done, 'webhook_address_in_use');
    if (
      refused &&
      (await this.confirm.confirm({
        title: 'Remplacer l’ancienne adresse ?',
        message:
          'Un webhook de cette connexion existe dans KulaMail sous une autre adresse que celle saisie. Il sera supprimé. Vérifiez d’abord cette adresse dans KulaMail : si une autre installation de la boutique l’utilise, elle ne recevra plus ses retours.',
        confirmLabel: 'Remplacer l’adresse',
        destructive: true,
      }))
    ) {
      await this.run(create(true), done);
    }
  }

  protected async loadDomains(verify: boolean): Promise<void> {
    if (this.busy()) return;
    this.busy.set(true);
    this.error.set('');
    const id = this.connection().id;
    try {
      this.domains.set(
        await firstValueFrom(
          verify ? this.api.verifyAdminKulamailDomains(id) : this.api.getAdminKulamailDomains(id),
        ),
      );
    } catch (error) {
      this.error.set(translateAdminApiError(error, 'Impossible de consulter les domaines chez KulaMail.'));
    } finally {
      this.busy.set(false);
    }
  }

  protected async activate(): Promise<void> {
    const test = this.testMode();
    const replaced = this.replaced();
    const moved = this.connection().senders.filter((sender) => sender.in_use).map((sender) => sender.store_name).join(', ');
    const effect = moved
      ? `Effet immédiat : les boutiques déjà sous KulaMail (${moved}) enverront leurs prochains messages par « ${this.connection().space_name} ». Les autres gardent leur transport actuel.`
      : 'Les boutiques restent sur leur transport actuel jusqu’à ce que vous choisissiez KulaMail dans les réglages.';
    if (
      await this.confirm.confirm({
        title: test ? 'Activer un espace de test ?' : 'Activer cette connexion ?',
        message:
          (test
            ? 'Un espace de test ne remet pas les messages à vos clients. Ne l’utilisez jamais pour une boutique ouverte. '
            : '') +
          effect +
          (replaced
            ? ` La connexion active « ${replaced.space_name} » est retirée définitivement : pour la réutiliser, vous devrez l’ajouter de nouveau avec ses clés.`
            : ''),
        confirmLabel: 'Activer',
      })
    ) {
      await this.run(
        () => this.api.activateAdminKulamail(this.connection().id, {
          accept_test_mode: test,
          replaces: replaced?.id ?? null,
        }),
        moved
          ? 'Connexion active. Les boutiques déjà sous KulaMail l’utilisent dès maintenant.'
          : 'Connexion active. Choisissez KulaMail comme transport pour l’utiliser.',
      );
    }
  }

  protected async retire(): Promise<void> {
    if (
      await this.confirm.confirm({
        title: 'Retirer cette connexion ?',
        message:
          'Elle n’enverra plus rien. Les messages déjà envoyés restent suivis pendant 30 jours, puis ses clés sont effacées de Gelyan.',
        confirmLabel: 'Retirer la connexion',
        destructive: true,
      })
    ) {
      await this.run(() => this.api.retireAdminKulamail(this.connection().id), 'Connexion retirée.');
    }
  }

  private async test(): Promise<void> {
    const { store, sender, recipient } = this.testModel();
    await this.run(
      () =>
        this.api.testAdminKulamail(this.connection().id, {
          store_id: store,
          ...(sender.trim() ? { sender_email: sender.trim() } : {}),
          ...(this.testMode() ? {} : { recipient: recipient.trim() }),
        }),
      'Test terminé. Consultez son résultat ci-dessous.',
    );
  }

  private async askSecret(data: SettingsSecretDialogData): Promise<string | undefined> {
    const ref = this.dialog.open<SettingsSecretDialogComponent, SettingsSecretDialogData, string>(
      SettingsSecretDialogComponent,
      { data, autoFocus: 'first-tabbable', restoreFocus: true },
    );
    return firstValueFrom(ref.afterClosed());
  }

  /** Returns true when the server refused with `expected`, which the caller then handles. */
  private async run(action: () => Observable<unknown>, done: string, expected?: string): Promise<boolean> {
    if (this.busy()) return false;
    this.busy.set(true);
    this.error.set('');
    try {
      await firstValueFrom(action());
      this.snackbar.open(done, 'Fermer', { duration: 5000 });
    } catch (error) {
      if (expected && adminProblemCode(error) === expected) return true;
      this.error.set(translateAdminApiError(error, 'L’opération a échoué. La connexion n’a pas été modifiée.'));
    } finally {
      this.busy.set(false);
      this.changed.emit();
    }
    return false;
  }
}
