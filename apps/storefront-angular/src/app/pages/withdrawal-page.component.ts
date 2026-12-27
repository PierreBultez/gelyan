import { HttpErrorResponse } from '@angular/common/http';
import { Component, ElementRef, inject, signal } from '@angular/core';
import { FormField, FormRoot, applyEach, email, form, max, maxLength, min, required, validate } from '@angular/forms/signals';
import { NgTemplateOutlet } from '@angular/common';
import { GelyanAPIService, type WithdrawalDeclarationDto, type WithdrawalReceiptDto } from '@gelyan/sdk-angular';
import { RouterLink } from '@angular/router';
import { firstValueFrom } from 'rxjs';

import { SeoService } from '../core/seo.service';
import { StoreContextService } from '../core/store-context.service';
import { AlertComponent } from '../ui/alert.component';
import { IconComponent } from '../ui/icon.component';

interface Draft {
  given_name: string;
  family_name: string;
  submitted_order_reference: string;
  receipt_email: string;
  requested_items: { description: string; qty: number }[];
  reason: string;
}

@Component({
  selector: 'gelyan-withdrawal-page',
  imports: [AlertComponent, FormRoot, FormField, IconComponent, NgTemplateOutlet, RouterLink],
  templateUrl: './withdrawal-page.component.html',
  styles: [`
    .statement { white-space: pre-wrap; overflow-wrap: anywhere; }
    @media print {
      :host { display: block; background: white; color: black; }
      .no-print { display: none !important; }
      section { max-width: none; padding: 0; }
    }
  `],
})
export class WithdrawalPageComponent {
  protected readonly store = inject(StoreContextService);
  private readonly api = inject(GelyanAPIService);
  private readonly host = inject<ElementRef<HTMLElement>>(ElementRef);
  protected readonly draft = signal<Draft>({
    given_name: '', family_name: '', submitted_order_reference: '',
    receipt_email: '', requested_items: [], reason: '',
  });
  protected readonly reviewing = signal(false);
  protected readonly receipt = signal<WithdrawalReceiptDto | null>(null);
  protected readonly error = signal('');
  protected readonly validationAnnounced = signal(false);
  protected readonly submitting = signal(false);
  private attempt: { key: string; payload: string } | undefined;

  protected readonly declaration = form(this.draft, (value) => {
    required(value.given_name);
    required(value.family_name);
    required(value.submitted_order_reference);
    required(value.receipt_email);
    email(value.receipt_email);
    maxLength(value.given_name, 100);
    maxLength(value.family_name, 100);
    maxLength(value.submitted_order_reference, 2000);
    maxLength(value.receipt_email, 254);
    maxLength(value.reason, 2000);
    applyEach(value.requested_items, (item) => {
      required(item.description);
      maxLength(item.description, 300);
      required(item.qty);
      min(item.qty, 1);
      max(item.qty, 9999);
      validate(item.qty, ({ value }) => Number.isInteger(value()) ? undefined : { kind: 'integer' });
    });
  }, {
    submission: {
      action: async () => {
        const { given_name, family_name, submitted_order_reference, requested_items } = this.draft();
        if (![given_name, family_name, submitted_order_reference, ...requested_items.map(item => item.description)]
          .every(text => text.trim())) {
          this.announceValidation();
          return;
        }
        this.reviewing.set(true);
        this.validationAnnounced.set(false);
        this.error.set('');
        this.focus('withdrawal-review');
      },
      onInvalid: () => this.announceValidation(),
    },
  });

  constructor() {
    inject(SeoService).setPage({ title: 'Renoncer au contrat', noindex: true });
  }

  /** The button leaves with the error: the focus goes to the title, above the form. */
  protected async retry() {
    if (await this.store.confirmed()) this.focus('withdrawal-title');
  }

  protected addItem() {
    this.draft.update(draft => ({
      ...draft, requested_items: [...draft.requested_items, { description: '', qty: 1 }],
    }));
    this.focus(`withdrawal-item-${this.draft().requested_items.length - 1}`);
  }

  protected removeItem(index: number) {
    this.draft.update(draft => ({
      ...draft, requested_items: draft.requested_items.filter((_, position) => position !== index),
    }));
    this.focus('withdrawal-add-item');
  }

  protected edit() {
    this.reviewing.set(false);
    this.focus('withdrawal-title');
  }

  private focus(id: string) {
    requestAnimationFrame(() => this.host.nativeElement.querySelector<HTMLElement>(`#${id}`)?.focus());
  }

  private announceValidation() {
    this.validationAnnounced.set(true);
    this.focus('withdrawal-errors');
  }

  protected async confirm() {
    if (!this.reviewing() || this.submitting()) return;
    this.submitting.set(true);
    this.error.set('');
    const draft = this.draft();
    const body: WithdrawalDeclarationDto = {
      ...draft,
      requested_items: draft.requested_items.length ? draft.requested_items : null,
      reason: draft.reason.trim() ? draft.reason : null,
    };
    try {
      const payload = JSON.stringify(body);
      if (this.attempt?.payload !== payload) {
        this.attempt = { key: crypto.randomUUID(), payload };
      }
      const receipt = await firstValueFrom(this.api.submitWithdrawal(body, {
        headers: { 'Idempotency-Key': this.attempt.key },
        transferCache: false,
      }));
      this.receipt.set(receipt);
      this.focus('withdrawal-receipt');
    } catch (error) {
      this.error.set(error instanceof HttpErrorResponse && error.status === 422
        ? 'Vérifiez votre adresse e-mail et les informations saisies, puis réessayez.'
        : 'Nous n’avons pas pu confirmer l’enregistrement. Réessayez ou contactez le marchand.');
      this.focus('withdrawal-submit-error');
    } finally {
      this.submitting.set(false);
    }
  }

  protected print() {
    window.print();
  }
}
