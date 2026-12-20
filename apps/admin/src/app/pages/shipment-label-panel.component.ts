import { Component, computed, inject, input, output, signal } from '@angular/core';
import { MatButtonModule } from '@angular/material/button';
import { MatDialog } from '@angular/material/dialog';
import {
  type AdminLabelPickupPointDto,
  type AdminShipmentDetailDto,
  type AdminShipmentLabelDto,
  type AdminShipmentTrackDto,
  type VoidLabelModeDto,
} from '@gelyan/sdk-angular';

import { formatAdminDateTime } from '../core/admin-dates';
import { AdminPdfDownloadService } from '../core/admin-pdf-download.service';
import {
  labelVoidModeLabel,
  shipmentLabelFormatLabel,
  shipmentLabelJobStatusLabel,
  shipmentLabelStatusLabel,
  shippingCarrierLabel,
} from '../core/admin-status-labels';
import { AdminAlertComponent } from '../ui/admin-alert.component';
import { AdminStatusBadgeComponent } from '../ui/admin-status-badge.component';
import {
  ShipmentLabelDialogComponent,
  type ShipmentLabelDialogData,
} from './shipment-label-dialog.component';
import {
  ShipmentLabelRetryDialogComponent,
  type ShipmentLabelRetryDialogData,
} from './shipment-label-retry-dialog.component';
import {
  ShipmentLabelVoidDialogComponent,
  type ShipmentLabelVoidDialogData,
} from './shipment-label-void-dialog.component';

const WEIGHT_FORMAT = new Intl.NumberFormat('fr-FR');

/**
 * Carrier shipping labels of one shipment (spec §6). Renders nothing when the carrier does not
 * support labels; otherwise shows the « Générer l'étiquette » action (or its French blocked
 * explanation), every label newest first with its state, download, portal verification, confirmed
 * retry and void actions. The operator role only reads: the API omits the action flags and masks
 * the recipient server-side.
 */
@Component({
  selector: 'gelyan-admin-shipment-label-panel',
  imports: [AdminAlertComponent, AdminStatusBadgeComponent, MatButtonModule],
  template: `
    @if (capability().supported) {
      <section
        class="space-y-2 rounded-md border border-line bg-surface-2 p-3"
        [attr.aria-labelledby]="'shipment-labels-heading-' + shipment().id"
        data-testid="shipment-label-panel"
      >
        <div class="flex flex-wrap items-center justify-between gap-2">
          <h3
            class="text-xs font-semibold tracking-wide text-text-muted uppercase"
            [id]="'shipment-labels-heading-' + shipment().id"
          >
            Étiquettes
          </h3>
          @if (capability().can_generate) {
            <button
              matButton="outlined"
              type="button"
              (click)="openGenerate()"
              data-testid="generate-label-button"
            >
              Générer l'étiquette
            </button>
          }
        </div>

        @if (lateTrackingWarning()) {
          <gelyan-admin-alert family="warn" data-testid="label-late-tracking-warning">
            L'e-mail d'expédition a déjà été envoyé au client : un lien de suivi ajouté après cet
            envoi n'y figurera pas. Le lien reste disponible dans l'espace client et dans le suivi
            invité.
          </gelyan-admin-alert>
        }

        @if (!capability().can_generate) {
          @if (blockedReason(); as reason) {
            <p class="text-sm text-text-muted" data-testid="label-blocked-reason">{{ reason }}</p>
          }
        }

        @if (capability().demo) {
          <gelyan-admin-alert family="info" data-testid="label-demo-note">
            {{ capability().message }}
          </gelyan-admin-alert>
        }

        @if (downloadError(); as failure) {
          <gelyan-admin-alert family="danger" data-testid="label-download-error">{{ failure }}</gelyan-admin-alert>
        }

        @if (labels().length) {
          <ul class="space-y-2">
            @for (label of labels(); track label.id) {
              @let badge = statusLabel(label.status);
              <li
                class="space-y-2 rounded-md border border-line bg-surface p-3"
                [attr.data-label-status]="label.status"
                [attr.data-label-id]="label.id"
                data-testid="shipment-label"
              >
                <div class="flex flex-wrap items-center justify-between gap-2">
                  <div class="flex flex-wrap items-center gap-2 text-sm">
                    <gelyan-admin-status-badge
                      [label]="badge.label"
                      [family]="badge.family"
                      data-testid="label-status-badge"
                    />
                    <span class="text-text-muted">
                      {{ carrierTitle(label) }} · {{ weight(label.weight_grams) }} · demandée le
                      {{ dateTime(label.created_at) }}
                    </span>
                  </div>
                  <div class="flex flex-wrap items-center gap-2">
                    @if (
                      label.status === 'created' &&
                      label.download_allowed &&
                      !label.file_deleted_at
                    ) {
                      <button
                        matButton="outlined"
                        type="button"
                        [disabled]="downloadingId() === label.id"
                        (click)="download(label)"
                        data-testid="label-download-button"
                      >
                        {{
                          downloadingId() === label.id
                            ? 'Téléchargement…'
                            : "Télécharger l'étiquette"
                        }}
                      </button>
                    }
                    @if (label.status === 'uncertain' && label.portal_url) {
                      <a
                        matButton="outlined"
                        [href]="label.portal_url"
                        target="_blank"
                        rel="noopener noreferrer"
                        data-testid="label-portal-link"
                        >Vérifier sur le portail du transporteur</a
                      >
                    }
                    @if (label.retry_allowed) {
                      <button
                        matButton="outlined"
                        type="button"
                        (click)="openRetry(label)"
                        data-testid="label-retry-button"
                      >
                        Relancer quand même
                      </button>
                    }
                    @if (label.void_allowed) {
                      <button
                        matButton="outlined"
                        type="button"
                        (click)="openVoid(label)"
                        data-testid="label-void-button"
                      >
                        Annuler l'étiquette
                      </button>
                    }
                    @if (
                      label.void_allowed &&
                      label.status === 'created' &&
                      capability().supports_cancellation
                    ) {
                      <button
                        matButton
                        type="button"
                        (click)="openVoid(label, 'portal')"
                        data-testid="label-void-portal-button"
                      >
                        Confirmer une annulation sur le portail
                      </button>
                    }
                  </div>
                </div>

                @if (label.status === 'requested') {
                  <p class="text-sm text-text-muted" data-testid="label-job-progress">
                    @if (label.job_status === 'dead') {
                      <strong class="font-medium text-danger-ink">{{ jobProgress(label) }}</strong>
                      : la tâche de préparation s'est arrêtée avant de produire l'étiquette. L'état
                      de l'étiquette se met à jour automatiquement.
                    } @else {
                      {{ jobProgress(label) }}
                    }
                  </p>
                }

                @if (label.status === 'created' && label.file_deleted_at) {
                  <p class="text-sm text-warn-ink" data-testid="label-file-deleted">
                    Fichier supprimé (conservation, effacement ou annulation) le
                    {{ dateTime(label.file_deleted_at) }}. Le numéro de colis et l'empreinte restent
                    conservés.
                  </p>
                }

                @if (label.status === 'failed') {
                  <gelyan-admin-alert
                    family="danger"
                    title="La génération a échoué"
                    data-testid="label-failure-message"
                  >
                    {{ label.failure_message || 'La génération de l’étiquette a échoué.' }}
                  </gelyan-admin-alert>
                  @if (capability().can_generate) {
                    <p class="text-sm text-text-muted">
                      Une étiquette en échec ne bloque plus l'expédition : vous pouvez demander une
                      nouvelle étiquette.
                    </p>
                  }
                }

                @if (label.status === 'uncertain') {
                  <gelyan-admin-alert family="warn" data-testid="label-uncertain-note">
                    Issue incertaine : un colis a peut-être déjà été créé chez le transporteur.
                    Gelyan ne relance jamais une étiquette incertaine automatiquement. Vérifiez
                    d'abord sur le portail du transporteur, puis relancez ou annulez en connaissance
                    de cause.
                  </gelyan-admin-alert>
                }

                @if (label.status === 'voided') {
                  <p class="text-sm" data-testid="label-void-audit">{{ voidAudit(label) }}</p>
                }

                <dl class="grid gap-x-4 gap-y-1 text-sm sm:grid-cols-[auto_1fr]">
                  <dt class="text-text-muted">Référence transporteur</dt>
                  <dd class="font-mono" data-testid="label-carrier-reference">
                    {{ label.carrier_reference }}
                  </dd>
                  @if (label.parcel_number) {
                    <dt class="text-text-muted">Numéro de colis</dt>
                    <dd class="font-mono" data-testid="label-parcel-number">
                      {{ label.parcel_number }}
                    </dd>
                  }
                  @if (label.label_format) {
                    <dt class="text-text-muted">Format</dt>
                    <dd>{{ formatLabel(label.label_format) }}</dd>
                  }
                  <dt class="text-text-muted">Demande</dt>
                  <dd>{{ requestAudit(label) }}</dd>
                  @if (label.operator_retry_at) {
                    <dt class="text-text-muted">Relance</dt>
                    <dd data-testid="label-retry-audit">{{ retryAudit(label) }}</dd>
                  }
                  @if (label.attempt_started_at || label.attempt_finished_at) {
                    <dt class="text-text-muted">Tentative</dt>
                    <dd data-testid="label-attempt-audit">{{ attemptAudit(label) }}</dd>
                  }
                  @if (label.attempts > 0) {
                    <dt class="text-text-muted">Tentatives</dt>
                    <dd>{{ label.attempts }}</dd>
                  }
                </dl>
                @if (label.status === 'created') {
                  <div class="space-y-1 text-sm">
                    @if (labelTrack(label); as track) {
                      @if (track.tracking_url) {
                        <p>
                          <a
                            class="text-link underline"
                            [href]="track.tracking_url"
                            target="_blank"
                            rel="noopener noreferrer"
                            data-testid="label-tracking-link"
                            >Suivre le colis {{ track.tracking_number }} chez le transporteur</a
                          >
                        </p>
                      }
                      <p class="text-text-muted" data-testid="label-tracking-note">
                        Numéro de suivi de l'étiquette :
                        <span class="font-mono">{{ track.tracking_number }}</span> (également dans
                        les numéros de suivi de l'expédition).
                      </p>
                    } @else {
                      <p class="text-text-muted" data-testid="label-tracking-note">
                        Le numéro de colis est ajouté aux numéros de suivi de l'expédition ; le lien
                        transporteur y figure.
                      </p>
                    }
                  </div>
                }
              </li>
            }
          </ul>
        } @else {
          <p class="text-sm text-text-muted" data-testid="no-shipment-label">
            Aucune étiquette pour cette expédition.
          </p>
        }
      </section>
    }
  `,
})
export class ShipmentLabelPanelComponent {
  readonly shipment = input.required<AdminShipmentDetailDto>();
  /** Emitted when the server state may have changed and the shipment list must be reloaded. */
  readonly changed = output<void>();
  /** Emitted for the section's polite live region. */
  readonly announce = output<string>();

  private readonly dialog = inject(MatDialog);
  private readonly downloads = inject(AdminPdfDownloadService);

  protected readonly capability = computed(() => this.shipment().label_capability);
  protected readonly labels = computed(() =>
    [...this.shipment().labels].sort(
      (a, b) => Date.parse(b.created_at) - Date.parse(a.created_at) || b.id.localeCompare(a.id),
    ),
  );
  protected readonly blockedReason = computed(() => {
    const capability = this.capability();
    if (capability.can_generate) return null;
    return (
      capability.generate_blocked_reason ||
      capability.message ||
      "La génération d'étiquette n'est pas disponible pour le moment."
    );
  });
  /** A dispatch e-mail already sent cannot include a tracking link added afterwards (P14H-036). */
  protected readonly lateTrackingWarning = computed(() =>
    ['shipped', 'in_transit'].includes(this.shipment().status),
  );
  protected readonly downloadError = signal<string | null>(null);
  protected readonly downloadingId = signal<string | null>(null);

  protected readonly statusLabel = shipmentLabelStatusLabel;
  protected readonly formatLabel = shipmentLabelFormatLabel;
  protected readonly dateTime = formatAdminDateTime;

  protected carrierTitle(label: AdminShipmentLabelDto): string {
    return shippingCarrierLabel(label.carrier_code);
  }

  /**
   * Tracking row added by this label, matched by provenance (`source_label_id`), never by a
   * same-number row typed by hand (P14H-022). Unlike a manual row, it cannot be deleted directly.
   */
  protected labelTrack(label: AdminShipmentLabelDto): AdminShipmentTrackDto | null {
    return this.shipment().tracks.find((track) => track.source_label_id === label.id) ?? null;
  }

  protected weight(grams: number): string {
    return `${WEIGHT_FORMAT.format(grams)} g`;
  }

  protected jobProgress(label: AdminShipmentLabelDto): string {
    return shipmentLabelJobStatusLabel(label.job_status) ?? 'En préparation…';
  }

  protected requestAudit(label: AdminShipmentLabelDto): string {
    const when = formatAdminDateTime(label.created_at);
    return label.requested_by_admin_name
      ? `par ${label.requested_by_admin_name} le ${when}`
      : `le ${when}`;
  }

  protected retryAudit(label: AdminShipmentLabelDto): string {
    const parts = [
      label.operator_retry_by_admin_name ? `par ${label.operator_retry_by_admin_name}` : null,
      label.operator_retry_at ? `le ${formatAdminDateTime(label.operator_retry_at)}` : null,
    ].filter(Boolean);
    const reason = label.operator_retry_reason ? ` · motif : ${label.operator_retry_reason}` : '';
    return `${parts.join(' ') || 'Relance enregistrée'}${reason}`;
  }

  protected attemptAudit(label: AdminShipmentLabelDto): string {
    const start = label.attempt_started_at
      ? formatAdminDateTime(label.attempt_started_at)
      : null;
    const end = label.attempt_finished_at
      ? formatAdminDateTime(label.attempt_finished_at)
      : null;
    if (start && end) return `du ${start} au ${end}`;
    if (start) return `démarrée le ${start}`;
    return `terminée le ${end}`;
  }

  protected voidAudit(label: AdminShipmentLabelDto): string {
    const parts = [labelVoidModeLabel(label.void_mode) ?? 'Étiquette annulée'];
    if (label.voided_at) parts.push(`le ${formatAdminDateTime(label.voided_at)}`);
    if (label.voided_by_admin_name) parts.push(`par ${label.voided_by_admin_name}`);
    const reason = label.void_reason ? ` Motif : ${label.void_reason}` : '';
    return `${parts.join(' ')}.${reason}`;
  }

  protected openGenerate(): void {
    const shipment = this.shipment();
    const capability = shipment.label_capability;
    if (!capability.can_generate) return;
    this.downloadError.set(null);
    const ref = this.dialog.open<
      ShipmentLabelDialogComponent,
      ShipmentLabelDialogData,
      AdminShipmentLabelDto | undefined
    >(ShipmentLabelDialogComponent, {
      data: {
        shipmentId: shipment.id,
        shipmentNumber: shipment.shipment_number,
        recipient: shipment.label_recipient ?? null,
        pickupPoint: this.frozenPickupPoint(shipment),
        format: capability.format ?? null,
        suggestedWeightGrams: shipment.suggested_label_weight_grams,
        demo: capability.demo,
        onRefresh: () => this.changed.emit(),
      },
      width: '640px',
      maxWidth: 'calc(100vw - 32px)',
      // Initial focus on the weight field (README §9); the selector also works headless.
      autoFocus: '#labelWeight',
      restoreFocus: true,
    });
    ref.afterClosed().subscribe((label) => {
      if (!label) return;
      this.announce.emit(
        `Étiquette demandée pour l'expédition ${shipment.shipment_number}. La préparation commence.`,
      );
      this.changed.emit();
    });
  }

  protected openRetry(label: AdminShipmentLabelDto): void {
    if (!label.retry_allowed) return;
    const shipment = this.shipment();
    this.downloadError.set(null);
    const ref = this.dialog.open<
      ShipmentLabelRetryDialogComponent,
      ShipmentLabelRetryDialogData,
      AdminShipmentLabelDto | undefined
    >(ShipmentLabelRetryDialogComponent, {
      data: {
        label,
        attemptVersion: label.attempt_version,
        shipmentNumber: shipment.shipment_number,
        carrierTitle: this.carrierTitle(label),
        onRefresh: () => this.changed.emit(),
      },
      width: '560px',
      maxWidth: 'calc(100vw - 32px)',
      autoFocus: 'first-tabbable',
      restoreFocus: true,
    });
    ref.afterClosed().subscribe((updated) => {
      if (!updated) return;
      this.announce.emit(`Étiquette relancée pour l'expédition ${shipment.shipment_number}.`);
      this.changed.emit();
    });
  }

  protected openVoid(label: AdminShipmentLabelDto, requestedMode?: VoidLabelModeDto): void {
    if (!label.void_allowed) return;
    const shipment = this.shipment();
    const mode: VoidLabelModeDto =
      requestedMode ??
      (shipment.label_capability.supports_cancellation && label.status === 'created'
        ? 'carrier'
        : 'portal');
    this.downloadError.set(null);
    const ref = this.dialog.open<
      ShipmentLabelVoidDialogComponent,
      ShipmentLabelVoidDialogData,
      AdminShipmentLabelDto | undefined
    >(ShipmentLabelVoidDialogComponent, {
      data: {
        label,
        attemptVersion: label.attempt_version,
        shipmentNumber: shipment.shipment_number,
        carrierTitle: this.carrierTitle(label),
        mode,
        onRefresh: () => this.changed.emit(),
      },
      width: '560px',
      maxWidth: 'calc(100vw - 32px)',
      autoFocus: 'first-tabbable',
      restoreFocus: true,
    });
    ref.afterClosed().subscribe((voided) => {
      if (!voided) return;
      this.announce.emit(`Étiquette annulée pour l'expédition ${shipment.shipment_number}.`);
      this.changed.emit();
    });
  }

  protected async download(label: AdminShipmentLabelDto): Promise<void> {
    if (!label.download_allowed || label.file_deleted_at || this.downloadingId()) return;
    this.downloadingId.set(label.id);
    this.downloadError.set(null);
    try {
      const outcome = await this.downloads.downloadShipmentLabel(label);
      if (outcome.ok) {
        this.announce.emit(
          `Étiquette téléchargée pour l'expédition ${this.shipment().shipment_number}.`,
        );
      } else {
        const message = outcome.message ?? "Impossible de télécharger l’étiquette.";
        this.downloadError.set(message);
        this.announce.emit(message);
        if (outcome.code === 'label_not_ready' || outcome.code === 'label_file_deleted') {
          // The label state changed on the server: reload so the file note or job progress is right.
          this.changed.emit();
        }
      }
    } finally {
      this.downloadingId.set(null);
    }
  }

  private frozenPickupPoint(shipment: AdminShipmentDetailDto): AdminLabelPickupPointDto | null {
    if (shipment.label_recipient?.pickup_point) return shipment.label_recipient.pickup_point;
    const snapshot = shipment.pickup_point_snapshot;
    if (!snapshot) return null;
    return {
      point_id: snapshot.point_id,
      name: snapshot.name,
      street_lines: snapshot.street_lines,
      postcode: snapshot.postcode,
      city: snapshot.city,
      country_code: snapshot.country_code,
    };
  }
}
