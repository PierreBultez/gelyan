import { inject } from '@angular/core';
import type { CanDeactivateFn } from '@angular/router';

import { ConfirmActionService } from './confirm-action.service';

/** Implemented by pages whose editable state goes through the save bar (README §2.5). */
export interface HasUnsavedChanges {
  /** Number of edits not saved yet; `0` lets the navigation through without asking. */
  unsavedChangesCount(): number;
}

/**
 * `CanDeactivate` guard: leaving a page with unsaved edits asks for confirmation with the
 * verbatim copy of README §8 (« Quitter sans enregistrer ? Vos {n} modifications seront perdues. »).
 */
export const unsavedChangesGuard: CanDeactivateFn<HasUnsavedChanges> = async (component) => {
  const count = component?.unsavedChangesCount?.() ?? 0;
  if (count === 0) {
    return true;
  }
  return inject(ConfirmActionService).confirm({
    title: 'Quitter sans enregistrer ?',
    message:
      count === 1
        ? 'Votre modification sera perdue.'
        : `Vos ${count} modifications seront perdues.`,
    confirmLabel: 'Quitter sans enregistrer',
    cancelLabel: 'Rester sur la page',
    destructive: true,
  });
};
