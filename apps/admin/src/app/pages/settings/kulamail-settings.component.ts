import { Component, computed, inject, linkedSignal, signal } from '@angular/core';
import { FormField, FormRoot, form, required } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { MatFormFieldModule } from '@angular/material/form-field';
import { MatInputModule } from '@angular/material/input';
import { GelyanAPIService, type KulamailConnectionDto, type KulamailModeDto, getAdminKulamailResource } from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { formatAdminDateTime } from '../../core/admin-dates';
import { translateAdminApiError } from '../../core/admin-error';
import { AdminAlertComponent } from '../../ui/admin-alert.component';
import { KulamailConnectionComponent } from './kulamail-connection.component';

/** Connexions KulaMail du marchand (P1.3e). SMTP reste le transport par défaut. */
@Component({
  selector: 'gelyan-kulamail-settings',
  imports: [
    AdminAlertComponent,
    FormField,
    FormRoot,
    KulamailConnectionComponent,
    MatButtonModule,
    MatFormFieldModule,
    MatInputModule,
  ],
  templateUrl: './kulamail-settings.component.html',
})
export class KulamailSettingsComponent {
  private readonly api = inject(GelyanAPIService);
  protected readonly overview = getAdminKulamailResource();
  protected readonly data = computed(() => (this.overview.hasValue() ? this.overview.value() : null));
  protected readonly open = computed(
    () => this.data()?.connections.filter((connection) => connection.status !== 'retired') ?? [],
  );
  protected readonly retired = computed(
    () => this.data()?.connections.filter((connection) => connection.status === 'retired') ?? [],
  );
  protected readonly adding = signal(false);
  protected readonly error = signal('');
  protected readonly date = formatAdminDateTime;

  private readonly firstEntity = computed(() => this.data()?.legal_entities[0]?.id ?? '');
  private readonly model = linkedSignal(() => ({
    entity: this.firstEntity(),
    mode: 'live' as KulamailModeDto,
    key: '',
  }));
  protected readonly fields = form(
    this.model,
    (path) => {
      required(path.entity, { message: 'Choisissez une entité juridique.' });
      required(path.key, { message: 'Saisissez la clé d’envoi.' });
    },
    { submission: { action: async () => this.connect() } },
  );

  /** The saved mail settings decide which stores and senders each connection serves. */
  refresh(): void {
    this.overview.reload();
  }

  /** Activating `connection` retires this one. */
  protected replacedBy(connection: KulamailConnectionDto): KulamailConnectionDto | null {
    return (
      this.open().find(
        (other) =>
          other.status === 'active' &&
          other.id !== connection.id &&
          other.legal_entity_id === connection.legal_entity_id,
      ) ?? null
    );
  }

  protected start(): void {
    this.error.set('');
    this.adding.set(true);
  }

  protected cancel(): void {
    this.fields.key().reset('');
    this.adding.set(false);
  }

  private async connect(): Promise<void> {
    const { entity, mode, key } = this.model();
    this.error.set('');
    try {
      await firstValueFrom(
        this.api.connectAdminKulamail({ legal_entity_id: entity, mode, send_key: key }),
      );
      this.cancel();
      this.overview.reload();
    } catch (error) {
      this.error.set(translateAdminApiError(error, 'KulaMail n’a pas pu vérifier cette clé. Rien n’a été enregistré.'));
    }
  }
}
