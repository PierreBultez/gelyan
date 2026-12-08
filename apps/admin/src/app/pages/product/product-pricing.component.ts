import { Component, computed, inject, input, output, signal } from '@angular/core';
import { MatButtonModule } from '@angular/material/button';
import { MatDialog } from '@angular/material/dialog';
import { type AdminProductDetailDto, type AdminProductPriceDto, GelyanAPIService } from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { formatAdminDateTime } from '../../core/admin-dates';
import { ConfirmActionService } from '../../core/confirm-action.service';
import { AdminAlertComponent } from '../../ui/admin-alert.component';
import { type PriceChange, type PriceDialogData, ProductPriceDialogComponent } from './product-price-dialog.component';

export function priceIsRunning(period: { valid_from: string; valid_to?: string | null }, now = Date.now()): boolean {
  return Date.parse(period.valid_from) <= now && (!period.valid_to || Date.parse(period.valid_to) > now);
}

@Component({
  selector: 'gelyan-product-pricing',
  imports: [AdminAlertComponent, MatButtonModule],
  templateUrl: './product-pricing.component.html',
})
export class ProductPricingComponent {
  readonly product = input.required<AdminProductDetailDto>();
  readonly channelId = input.required<string>();
  readonly currency = input.required<string>();
  readonly changed = output<void>();

  private readonly api = inject(GelyanAPIService);
  private readonly dialog = inject(MatDialog);
  private readonly confirm = inject(ConfirmActionService);
  protected readonly busy = signal(false);
  protected readonly error = signal('');
  protected readonly date = formatAdminDateTime;
  protected readonly prices = computed(() => this.product().prices.filter((price) =>
    price.channel_id === this.channelId() && price.currency_code === this.currency() && !price.customer_group_id));
  protected readonly basePrices = computed(() => this.prices().filter((price) => Number(price.min_qty) === 1));
  protected readonly tiers = computed(() => this.prices().filter((price) => Number(price.min_qty) > 1)
    .sort((a, b) => Number(a.min_qty) - Number(b.min_qty) || b.valid_from.localeCompare(a.valid_from)));
  protected readonly currentBase = computed(() => this.basePrices().find((price) => priceIsRunning(price)));
  protected readonly promotions = computed(() => this.product().promotions.filter((promo) =>
    promo.channel_id === this.channelId() && promo.currency_code === this.currency() && !promo.customer_group_id));
  protected readonly history = computed(() => this.product().price_history.filter((entry) =>
    entry.channel_id === this.channelId() && entry.currency_code === this.currency()));
  protected readonly since = computed(() => {
    const omnibus = this.product().omnibus;
    const promotion = omnibus?.is_on_sale
      ? this.promotions().find((entry) => priceIsRunning(entry) && entry.promotional_price_display === omnibus.current_price_display)
      : undefined;
    return promotion?.valid_from ?? this.currentBase()?.valid_from;
  });

  /**
   * The modal dialog itself prevents a second opening: the trigger stays enabled so that MatDialog
   * can give the focus back to it on close (README §9), which a disabled button cannot receive.
   */
  protected async open(kind: PriceChange): Promise<void> {
    if (this.busy() || !this.channelId()) return;
    this.error.set('');
    const ref = this.dialog.open<ProductPriceDialogComponent, PriceDialogData, boolean>(
      ProductPriceDialogComponent, {
        data: { kind, productId: this.product().id, channelId: this.channelId(), currency: this.currency() },
        width: '34rem',
      },
    );
    if (await firstValueFrom(ref.afterClosed())) this.changed.emit();
  }

  protected removalLabel(period: { valid_from: string; valid_to?: string | null }): string | null {
    if (this.product().status === 'draft' || Date.parse(period.valid_from) > Date.now()) return 'Supprimer';
    return priceIsRunning(period) ? 'Terminer maintenant' : null;
  }

  protected priceRemovalLabel(price: AdminProductPriceDto): string | null {
    return this.product().status === 'active' && Number(price.min_qty) === 1 && priceIsRunning(price)
      ? null
      : this.removalLabel(price);
  }

  protected ineffectiveTier(price: AdminProductPriceDto): boolean {
    const base = this.currentBase();
    return !!base && priceIsRunning(price) && !price.discount_display;
  }

  protected async remove(id: string, label: string, promotion = false): Promise<void> {
    if (this.busy()) return;
    this.busy.set(true);
    this.error.set('');
    try {
      if (!await this.confirm.confirm({
        title: promotion ? 'Retirer cette promotion ?' : 'Retirer ce tarif ?',
        message: label === 'Terminer maintenant'
          ? "La période s'arrête immédiatement et reste conservée dans l'historique."
          : 'Cette période sera supprimée définitivement.',
        confirmLabel: label,
        destructive: true,
      })) return;
      const product = this.product().id;
      await firstValueFrom(promotion ? this.api.deleteAdminProductPromotion(product, id) : this.api.deleteAdminProductPrice(product, id));
      this.changed.emit();
    } catch {
      this.error.set("Impossible de retirer cette période tarifaire.");
    } finally {
      this.busy.set(false);
    }
  }
}
