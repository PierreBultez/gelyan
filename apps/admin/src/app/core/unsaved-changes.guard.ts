import { inject } from '@angular/core';
import type { CanDeactivateFn } from '@angular/router';

import { ConfirmActionService } from './confirm-action.service';

/** Implemented by pages whose editable state goes through the save bar (README §2.5). */
export interface HasUnsavedChanges {
  /** Number of edits not saved yet; `0` lets the navigation through without asking. */
  unsavedChangesCount(): number;
}

export function confirmUnsavedChanges(confirm: ConfirmActionService, count: number): Promise<boolean> {
  if (count === 0) return Promise.resolve(true);
  return confirm.confirm({
    title: 'Quitter sans enregistrer ?',
    message: count === 1 ? 'Votre modification sera perdue.' : `Vos ${count} modifications seront perdues.`,
    confirmLabel: 'Quitter sans enregistrer',
    cancelLabel: 'Rester sur la page',
    destructive: true,
  });
}

export const unsavedChangesGuard: CanDeactivateFn<HasUnsavedChanges> = (component) =>
  confirmUnsavedChanges(inject(ConfirmActionService), component?.unsavedChangesCount?.() ?? 0);
