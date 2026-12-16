import { DOCUMENT, NgComponentOutlet } from '@angular/common';
import { HttpErrorResponse } from '@angular/common/http';
import {
  afterRenderEffect,
  Component,
  computed,
  effect,
  ElementRef,
  inject,
  input,
  signal,
  viewChild,
} from '@angular/core';
import { toSignal } from '@angular/core/rxjs-interop';
import { FormField, FormRoot, form, maxLength, required, validate } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { MatDialog, MatDialogModule } from '@angular/material/dialog';
import { MatDividerModule } from '@angular/material/divider';
import { MatFormFieldModule } from '@angular/material/form-field';
import { MatInputModule } from '@angular/material/input';
import { MatMenuModule } from '@angular/material/menu';
import { MatSnackBar } from '@angular/material/snack-bar';
import { ActivatedRoute, RouterLink } from '@angular/router';
import {
  ADMIN_WIDGETS,
  type AdminDetailTabExtension,
  type AdminWidgetExtension,
  flattenAdminExtensions,
  ORDER_DETAIL_TABS,
} from '@gelyan/admin-sdk';
import {
  type AdminOrderDetailDto,
  type AdminPaymentRefundDto,
  type OrderNextAction,
  GelyanAPIService,
  getAdminOrderResource,
  listAdminOrdersResource,
} from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { normalizeAdminDecimal } from '../core/admin-decimal';
import { AdminAuthService } from '../core/admin-auth.service';
import { formatAdminDate, formatAdminDateTime } from '../core/admin-dates';
import { AdminOrderUpdatesService } from '../core/admin-order-updates.service';
import {
  fulfillmentStatusLabel,
  NEXT_ACTION_BANNER_LABELS,
  type AdminStatusFamily,
  orderStatusLabel,
  PAYMENT_ATTEMPT_LABELS,
  paymentStatusLabel,
  PICKUP_VERIFICATION_LABELS,
  refundStatusLabel,
} from '../core/admin-status-labels';
import {
  PAYMENT_ALERT_REASON_LABELS,
  PaymentAlertsPanelComponent,
} from '../core/payment-alerts-panel.component';
import { AdminAlertComponent } from '../ui/admin-alert.component';
import { AdminIconComponent } from '../ui/admin-icon.component';
import { AdminStatusBadgeComponent } from '../ui/admin-status-badge.component';
import {
  addressLines,
  contractFields,
  orderTimeline,
  snapshotText,
} from './admin-order-presentation';
import { orderListQuery, orderView, readOrderPosition } from './admin-orders-query';
import {
  ConfirmActionDialogComponent,
  type ConfirmActionDialogData,
  type ConfirmActionDialogResult,
} from './confirm-action-dialog.component';
import {
  ConfirmCancelDialogComponent,
  type ConfirmCancelDialogData,
  type ConfirmCancelDialogResult,
} from './confirm-cancel-dialog.component';
import { OrderContractDialogComponent } from './order-contract-dialog.component';
import { OrderCreditMemosSectionComponent } from './order-credit-memos-section.component';
import { OrderInvoicesSectionComponent } from './order-invoices-section.component';
import { OrderMailsSectionComponent } from './order-mails-section.component';
import { OrderShipmentsSectionComponent } from './order-shipments-section.component';

function decimalInputError(value: string) {
  return value && normalizeAdminDecimal(value) === null
    ? { kind: 'decimal', message: 'Saisissez un montant valide.' }
    : null;
}

const EMPTY_WIRE = { receivedAmount: '', bankReference: '', comment: '' };
const QUANTITY = new Intl.NumberFormat('fr-FR', { maximumFractionDigits: 4 });

@Component({
  selector: 'gelyan-admin-order-detail',
  imports: [
    FormRoot,
    FormField,
    NgComponentOutlet,
    RouterLink,
    MatButtonModule,
    MatDialogModule,
    MatDividerModule,
    MatFormFieldModule,
    MatInputModule,
    MatMenuModule,
    AdminAlertComponent,
    AdminIconComponent,
    AdminStatusBadgeComponent,
    PaymentAlertsPanelComponent,
    OrderMailsSectionComponent,
    OrderShipmentsSectionComponent,
    OrderInvoicesSectionComponent,
    OrderCreditMemosSectionComponent,
  ],
  templateUrl: './order-detail-page.component.html',
  styles: `
    #payment-panel {
      scroll-margin-block: 4rem;
    }
    .order-table :is(th, td) {
      padding: 0.65rem 0.75rem;
      vertical-align: top;
    }
    .order-table th {
      font-weight: 600;
    }
    .order-totals > div {
      display: flex;
      justify-content: space-between;
      gap: 0.75rem;
    }
    .order-totals > div.order-discounts {
      display: block;
    }
    .order-discount {
      display: flex;
      justify-content: space-between;
      gap: 0.75rem;
      margin: 0;
    }
  `,
})
export class OrderDetailPageComponent {
  readonly id = input.required<string>();

  private readonly api = inject(GelyanAPIService);
  private readonly dialog = inject(MatDialog);
  private readonly snackbar = inject(MatSnackBar);
  private readonly route = inject(ActivatedRoute);
  private readonly document = inject(DOCUMENT);
  private readonly orderUpdates = inject(AdminOrderUpdatesService);
  protected readonly auth = inject(AdminAuthService);
  protected readonly detailTabs = flattenAdminExtensions(
    inject(ORDER_DETAIL_TABS, { optional: true }) as
      readonly (readonly AdminDetailTabExtension[])[] | null,
  );
  protected readonly widgets = flattenAdminExtensions(
    inject(ADMIN_WIDGETS, { optional: true }) as
      readonly (readonly AdminWidgetExtension[])[] | null,
  ).filter((widget) => widget.slot === 'order_sidebar');
  protected readonly orderResource = getAdminOrderResource(this.id);
  protected readonly order = computed(() =>
    this.orderResource.hasValue() ? this.orderResource.value() : null,
  );
  protected readonly latestPayment = computed(() => this.order()?.payments.at(-1));
  protected readonly firstRefund = computed(() =>
    this.order()?.refunds.find((refund) => refund.can_mark_succeeded),
  );
  protected readonly timeline = computed(() => {
    const order = this.order();
    return order ? orderTimeline(order) : [];
  });
  protected readonly billingAddress = computed(() =>
    addressLines(this.order()?.billing_address_snapshot),
  );
  protected readonly shippingAddress = computed(() =>
    addressLines(this.order()?.shipping_address_snapshot),
  );
  protected readonly sameAddress = computed(
    () =>
      this.shippingAddress().length > 0 &&
      this.billingAddress().join('\n') === this.shippingAddress().join('\n'),
  );
  protected readonly phone = computed(
    () =>
      snapshotText(this.order()?.shipping_address_snapshot, 'phone') ||
      snapshotText(this.order()?.billing_address_snapshot, 'phone'),
  );
  protected readonly reservedUnits = computed(() =>
    QUANTITY.format(
      this.order()?.items.reduce(
        (total, item) =>
          item.product_id
            ? total +
              Math.max(
                0,
                Number(item.qty_ordered) - Number(item.qty_canceled) - Number(item.qty_shipped),
              )
            : total,
        0,
      ) ?? 0,
    ),
  );
  protected readonly orderLabel = orderStatusLabel;
  protected readonly paymentLabel = paymentStatusLabel;
  protected readonly fulfillmentLabel = fulfillmentStatusLabel;
  protected readonly pickupVerificationLabels = PICKUP_VERIFICATION_LABELS;
  protected readonly attemptLabels = PAYMENT_ATTEMPT_LABELS;
  protected readonly refundLabel = refundStatusLabel;
  protected readonly dateTime = formatAdminDateTime;
  protected readonly date = formatAdminDate;

  private readonly fragment = toSignal(this.route.fragment, {
    initialValue: this.route.snapshot.fragment,
  });
  private readonly query = toSignal(this.route.queryParamMap, {
    initialValue: this.route.snapshot.queryParamMap,
  });
  protected readonly withdrawalId = computed(() => this.query().get('retractation'));
  protected readonly listQuery = computed(() => {
    const query = this.query();
    const view = orderView(query);
    return view ? orderListQuery(query, view) : {};
  });
  private readonly position = computed(() => readOrderPosition(this.query().get('position')));
  private readonly neighborParams = computed(() => {
    const position = this.position();
    if (position === undefined || !orderView(this.query())) return undefined;
    return {
      ...this.listQuery(),
      offset: Math.max(0, position - 1),
      limit: position === 0 ? 2 : 3,
    };
  });
  private readonly neighbors = listAdminOrdersResource(this.neighborParams);
  protected readonly navigation = computed(() => {
    const rows = this.neighbors.hasValue() ? this.neighbors.value().items : [];
    const index = rows.findIndex((row) => row.id === this.id());
    const offset = this.neighborParams()?.offset ?? 0;
    const link = (i: number) => {
      const row = rows[i];
      if (!row) return null;
      const position = offset + i;
      const query = this.listQuery();
      const pageSize = query.limit ?? 25;
      return {
        id: row.id,
        query: { ...query, position, offset: Math.floor(position / pageSize) * pageSize },
      };
    };
    return {
      previous: index < 0 ? null : link(index - 1),
      next: index < 0 ? null : link(index + 1),
    };
  });

  private readonly paymentPanel = viewChild<ElementRef<HTMLElement>>('paymentPanel');
  private readonly wireAmount = viewChild<ElementRef<HTMLInputElement>>('wireAmount');
  private readonly shipmentsSection = viewChild(OrderShipmentsSectionComponent);
  private readonly invoicesSection = viewChild(OrderInvoicesSectionComponent);
  private readonly creditMemosSection = viewChild(OrderCreditMemosSectionComponent);
  protected readonly busy = signal(false);
  protected readonly actionMessage = signal<string | null>(null);
  protected readonly actionError = signal<string | null>(null);

  private readonly wireModel = signal({ ...EMPTY_WIRE });
  protected readonly wireForm = form(this.wireModel, (path) => {
    required(path.receivedAmount);
    validate(path.receivedAmount, ({ value }) => decimalInputError(value()));
  }, {
    submission: { action: () => this.confirmWire() },
  });
  private readonly commentModel = signal({ comment: '' });
  protected readonly commentForm = form(
    this.commentModel,
    (path) => {
      required(path.comment);
      maxLength(path.comment, 4000);
    },
    { submission: { action: () => this.submitNote() } },
  );
  private readonly lateWireModel = signal({ ...EMPTY_WIRE });
  protected readonly lateWireForm = form(
    this.lateWireModel,
    (path) => {
      required(path.receivedAmount);
      validate(path.receivedAmount, ({ value }) => decimalInputError(value()));
      required(path.bankReference);
    },
    { submission: { action: () => this.submitLateWireRefund() } },
  );

  constructor() {
    effect(() => {
      this.id();
      this.wireModel.set({ ...EMPTY_WIRE });
      this.commentModel.set({ comment: '' });
      this.lateWireModel.set({ ...EMPTY_WIRE });
      this.actionMessage.set(null);
      this.actionError.set(null);
    });
    let lastFocusedOrder: string | undefined;
    afterRenderEffect(() => {
      if (this.fragment() !== 'payment-panel') {
        lastFocusedOrder = undefined;
        return;
      }
      const panel = this.paymentPanel();
      if (panel && this.id() !== lastFocusedOrder) {
        lastFocusedOrder = this.id();
        this.focusPayment();
      }
    });
  }

  protected readonly nextActionBanner = NEXT_ACTION_BANNER_LABELS;

  protected hasNextActionBanner(order: AdminOrderDetailDto): boolean {
    return !!order.next_action && order.next_action !== 'none';
  }

  protected bannerTitle(action: string): string {
    return (NEXT_ACTION_BANNER_LABELS[action as OrderNextAction] ?? '').toLowerCase();
  }

  protected nextActionBannerFamily(action: OrderNextAction): AdminStatusFamily {
    switch (action) {
      case 'review_refund':
        return 'danger';
      case 'resume_on_hold':
        return 'warn';
      case 'complete':
        return 'done';
      case 'issue_invoice':
      case 'prepare_shipment':
      case 'confirm_bank_transfer':
        return 'info';
      default:
        return 'neutral';
    }
  }

  /** Primary action of the « Prochaine étape » banner for the P1.2 next actions (spec §1.4). */
  protected startNextAction(order: AdminOrderDetailDto): void {
    switch (order.next_action) {
      case 'issue_invoice':
        this.invoicesSection()?.openIssueDialog();
        break;
      case 'prepare_shipment':
        this.shipmentsSection()?.openCreateDialog();
        break;
      default:
        break;
    }
  }

  protected onPostPaymentChanged(): void {
    this.orderResource.reload();
    this.orderUpdates.notify();
  }

  protected onInvoiceIssued(): void {
    this.creditMemosSection()?.refreshInvoices();
    this.onPostPaymentChanged();
  }

  protected canHold(order: AdminOrderDetailDto): boolean {
    return order.order_status === 'pending' || order.order_status === 'confirmed';
  }

  protected canUnhold(order: AdminOrderDetailDto): boolean {
    return order.order_status === 'on_hold';
  }

  protected canCancelPreInvoice(order: AdminOrderDetailDto): boolean {
    return (
      (order.order_status === 'pending' || order.order_status === 'on_hold') &&
      ['unpaid', 'pending', 'failed'].includes(order.payment_status) &&
      order.fulfillment_status === 'unfulfilled'
    );
  }

  protected canComplete(order: AdminOrderDetailDto): boolean {
    return (
      order.order_status === 'confirmed' &&
      ['paid', 'partially_refunded', 'refunded'].includes(order.payment_status) &&
      ['delivered', 'returned'].includes(order.fulfillment_status)
    );
  }

  protected awaitsShipments(order: AdminOrderDetailDto): boolean {
    return (
      ['confirmed', 'on_hold'].includes(order.order_status) &&
      ['authorized', 'paid', 'partially_refunded', 'refunded'].includes(order.payment_status) &&
      order.fulfillment_status === 'unfulfilled'
    );
  }

  protected canConfirmWire(order: AdminOrderDetailDto): boolean {
    return (
      ['pending', 'on_hold'].includes(order.order_status) &&
      order.payment_status === 'pending' &&
      order.payments.some(
        (payment) => payment.provider_code === 'bank_transfer' && payment.status === 'pending',
      )
    );
  }

  protected focusPayment(): void {
    const panel = this.paymentPanel()?.nativeElement;
    panel?.scrollIntoView?.({ block: 'start' });
    (this.wireAmount()?.nativeElement ?? panel)?.focus({ preventScroll: true });
  }

  protected focusRefund(refundId: string): void {
    const button = this.document.getElementById(`refund-${refundId}`);
    button?.focus();
  }

  protected refundReason(refund: AdminPaymentRefundDto): string {
    const reason = snapshotText(refund.metadata, 'reason');
    if (reason === 'late_wire_after_expiry') return 'Virement reçu après annulation';
    return Object.hasOwn(PAYMENT_ALERT_REASON_LABELS, reason)
      ? PAYMENT_ALERT_REASON_LABELS[reason as keyof typeof PAYMENT_ALERT_REASON_LABELS]
      : 'Remboursement de la commande';
  }

  protected refundMethod(refund: AdminPaymentRefundDto, order: AdminOrderDetailDto): string {
    return (
      order.payments.find((payment) => payment.id === refund.order_payment_id)?.method_title ??
      (refund.provider_code === 'bank_transfer'
        ? 'Virement bancaire'
        : refund.provider_code === 'stripe'
          ? 'Carte (Stripe)'
          : 'Autre moyen de paiement')
    );
  }

  protected isCanceledQuantity(quantity: string): boolean {
    return Number(quantity) > 0;
  }

  protected async copyEmail(email: string): Promise<void> {
    try {
      await this.document.defaultView?.navigator.clipboard.writeText(email);
      this.snackbar.open('Adresse e-mail copiée.', 'Fermer', { duration: 3000 });
    } catch {
      this.snackbar.open('Impossible de copier l’adresse e-mail.', 'Fermer', { duration: 5000 });
    }
  }

  protected async copyPickupPointId(pointId: string): Promise<void> {
    try {
      await this.document.defaultView?.navigator.clipboard.writeText(pointId);
      this.snackbar.open('Identifiant du point relais copié.', 'Fermer', { duration: 3000 });
    } catch {
      this.snackbar.open('Impossible de copier l’identifiant du point relais.', 'Fermer', { duration: 5000 });
    }
  }

  protected openContract(order: AdminOrderDetailDto): void {
    this.dialog.open(OrderContractDialogComponent, {
      data: contractFields(order),
      width: '640px',
      autoFocus: 'first-heading',
    });
  }

  private async confirmAction(
    data: ConfirmActionDialogData,
    restoreFocus: string | boolean = true,
  ): Promise<ConfirmActionDialogResult | null> {
    const ref = this.dialog.open<
      ConfirmActionDialogComponent,
      ConfirmActionDialogData,
      ConfirmActionDialogResult
    >(ConfirmActionDialogComponent, {
      data,
      width: '480px',
      autoFocus: data.inputLabel ? '#confirmActionInput' : 'first-heading',
      restoreFocus,
    });
    const result = await firstValueFrom(ref.afterClosed());
    return result?.confirmed ? result : null;
  }

  protected async holdOrder(order: AdminOrderDetailDto): Promise<void> {
    const confirmed = await this.confirmAction(
      {
        title: `Suspendre la commande ${order.order_number} ?`,
        message:
          'Indiquez le motif de la suspension. Il sera ajouté à l’historique de la commande.',
        confirmLabel: 'Suspendre la commande',
        inputLabel: 'Motif de la suspension',
        inputRequired: true,
      },
      '#order-more-actions',
    );
    if (!confirmed?.value.trim()) return;
    await this.runAction(
      order.id,
      () => firstValueFrom(this.api.holdAdminOrder(order.id, { reason: confirmed.value.trim() })),
      'Commande suspendue.',
      'Impossible de suspendre la commande.',
    );
  }

  protected async unholdOrder(orderId: string): Promise<void> {
    await this.runAction(
      orderId,
      () =>
        firstValueFrom(this.api.unholdAdminOrder(orderId, { reason: 'Levée de suspension Admin' })),
      'Suspension levée.',
      'Impossible de lever la suspension.',
    );
  }

  protected async completeOrder(orderId: string): Promise<void> {
    await this.runAction(
      orderId,
      () =>
        firstValueFrom(
          this.api.transitionAdminOrder(orderId, {
            order_status: 'completed',
            comment: 'Clôture commande',
          }),
        ),
      'Commande clôturée.',
      'Impossible de clôturer la commande.',
    );
  }

  protected async markRefundSucceeded(
    order: AdminOrderDetailDto,
    refund: AdminPaymentRefundDto,
  ): Promise<void> {
    if (!this.auth.canWritePayments() || !refund.can_mark_succeeded) return;
    const confirmed = await this.confirmAction({
      title: `Confirmer le remboursement de la commande ${order.order_number} ?`,
      message: `Confirmez que le remboursement de ${refund.amount_display} a bien été effectué. Cette confirmation est définitive.`,
      confirmLabel: 'Marquer remboursé',
      inputLabel: 'Référence du remboursement (optionnelle)',
      destructive: true,
    });
    if (!confirmed) return;
    await this.runAction(
      order.id,
      () =>
        firstValueFrom(
          this.api.markAdminPaymentRefundSucceeded(refund.id, {
            provider_refund_id: confirmed.value || undefined,
            comment: 'Remboursement confirmé',
          }),
        ),
      'Remboursement marqué comme effectué.',
      'Impossible de confirmer ce remboursement.',
    );
  }

  private async submitNote(): Promise<void> {
    const order = this.order();
    const comment = this.commentModel().comment.trim();
    if (!order || !comment) return;
    if (
      (await this.runAction(
        order.id,
        () => firstValueFrom(this.api.addAdminOrderComment(order.id, { comment })),
        'Note interne publiée.',
        'Impossible de publier la note.',
        false,
      )) &&
      this.id() === order.id
    ) {
      this.commentModel.set({ comment: '' });
    }
  }

  private async submitLateWireRefund(): Promise<void> {
    const order = this.order();
    if (!order || order.order_status !== 'canceled' || !this.auth.canWritePayments()) return;
    const values = this.lateWireModel();
    const bankReference = values.bankReference.trim();
    const amount = normalizeAdminDecimal(values.receivedAmount);
    if (!bankReference || amount === null) return;
    const confirmed = await this.confirmAction({
      title: `Enregistrer le virement reçu pour ${order.order_number} ?`,
      message: `Un remboursement à effectuer sera ajouté pour le virement de référence ${bankReference}. La commande reste annulée.`,
      confirmLabel: 'Enregistrer le remboursement',
      destructive: true,
    });
    if (!confirmed) return;
    if (
      (await this.runAction(
        order.id,
        () =>
          firstValueFrom(
            this.api.recordAdminLateWireRefund(order.id, {
              received_amount: {
                amount,
                currency: order.currency_code,
              },
              bank_reference: bankReference,
              comment: values.comment.trim() || undefined,
            }),
          ),
        'Virement enregistré. Le remboursement reste à effectuer.',
        'Impossible d’enregistrer ce virement.',
      )) &&
      this.id() === order.id
    ) {
      this.lateWireModel.set({ ...EMPTY_WIRE });
    }
  }

  private async confirmWire(): Promise<void> {
    const order = this.order();
    if (!order || !this.auth.canWritePayments() || !this.canConfirmWire(order)) return;
    const values = this.wireModel();
    const amount = normalizeAdminDecimal(values.receivedAmount);
    if (amount === null) return;
    if (
      (await this.runAction(
        order.id,
        () =>
          firstValueFrom(
            this.api.confirmAdminBankTransfer(order.id, {
              received_amount: {
                amount,
                currency: order.currency_code,
              },
              bank_reference: values.bankReference.trim() || undefined,
              comment: values.comment.trim() || undefined,
            }),
          ),
        'Virement bancaire confirmé.',
        'Impossible de confirmer la réception du virement.',
      )) &&
      this.id() === order.id
    ) {
      this.wireModel.set({ ...EMPTY_WIRE });
    }
  }

  protected async requestCancelOrder(order: AdminOrderDetailDto): Promise<void> {
    const ref = this.dialog.open<
      ConfirmCancelDialogComponent,
      ConfirmCancelDialogData,
      ConfirmCancelDialogResult
    >(ConfirmCancelDialogComponent, {
      data: { orderNumber: order.order_number },
      width: '460px',
      autoFocus: '#cancelReason',
      restoreFocus: '#order-more-actions',
    });
    const result = await firstValueFrom(ref.afterClosed());
    if (!result?.confirmed) return;
    await this.runAction(
      order.id,
      () =>
        firstValueFrom(
          this.api.cancelAdminOrder(order.id, {
            reason: result.reason || 'Annulation manuelle depuis Gelyan Admin',
          }),
        ),
      'Commande annulée et stock réservé libéré.',
      'Impossible d’annuler cette commande.',
    );
  }

  private async runAction(
    orderId: string,
    action: () => Promise<unknown>,
    success: string,
    fallback: string,
    affectsQueue = true,
  ): Promise<boolean> {
    if (this.busy() || this.id() !== orderId) return false;
    this.busy.set(true);
    this.actionError.set(null);
    this.actionMessage.set(null);
    try {
      await action();
      if (affectsQueue) this.orderUpdates.notify();
      if (this.id() === orderId) {
        this.actionMessage.set(success);
        this.orderResource.reload();
      }
      return true;
    } catch (error) {
      if (this.id() === orderId) this.actionError.set(this.actionErrorMessage(error, fallback));
      return false;
    } finally {
      this.busy.set(false);
    }
  }

  private actionErrorMessage(error: unknown, fallback: string): string {
    if (!(error instanceof HttpErrorResponse)) return fallback;
    const type = snapshotText(error.error, 'type');
    switch (type) {
      case 'urn:gelyan:error:amount_mismatch':
        return `Le montant reçu doit correspondre au montant attendu de ${this.order()?.grand_total_display ?? 'la commande'}.`;
      case 'urn:gelyan:error:refund_in_progress_at_provider':
        return 'Le remboursement est en cours chez le prestataire de paiement.';
      default:
        return error.status === 403 ? 'Votre rôle ne permet pas cette action.' : fallback;
    }
  }
}
