import { Component, computed, input } from '@angular/core';

import { MAX_PASSWORD_CHARS, localPolicy } from '../core/password-policy';
import { IconComponent } from './icon.component';

/**
 * Password rules that can be checked while typing (spec §2, CNIL 2022-100). Each rule shows its
 * state with an icon AND a word, never colour alone. The list is the field's description
 * (`{for}-hint`); only a change of the overall state is announced, through a polite status, so
 * typing is never interrupted. The common-password list stays on the server.
 */
@Component({
  selector: 'kp-password-checklist',
  imports: [IconComponent],
  template: `
    <div class="kp-stack gap-1" [id]="for() + '-hint'" data-testid="password-checklist">
      <p class="kp-help">Votre mot de passe doit :</p>
      <ul class="kp-stack gap-1 kp-sm">
        @for (rule of rules(); track rule.id) {
          <li class="kp-row gap-2" [attr.data-rule]="rule.id" [attr.data-met]="rule.met">
            <kp-icon [name]="rule.met ? 'check' : 'minus'" size="sm" />
            <span>{{ rule.label }}<span class="kp-sr"> : {{ rule.met ? 'respecté' : 'pas encore respecté' }}</span></span>
          </li>
        }
      </ul>
      <p class="kp-help">Les mots de passe trop courants sont refusés lors de l’envoi.</p>
    </div>
    <p class="kp-sr" role="status">{{ summary() }}</p>
  `,
})
export class PasswordChecklistComponent {
  /** Id of the password control. */
  readonly for = input.required<string>();
  readonly password = input('');
  /** Account address, when known, for the « contains e-mail » rule. */
  readonly email = input<string | null>(null);

  private readonly policy = computed(() => localPolicy(this.password(), this.email()));

  protected readonly rules = computed(() => {
    const p = this.policy();
    const typed = p.length > 0;
    const out = [
      {
        id: 'strength',
        label:
          'compter au moins 8 caractères avec trois types parmi minuscules, majuscules, chiffres et caractères spéciaux, ou former une phrase plus longue (par exemple 11 lettres minuscules)',
        met: p.strong,
      },
      { id: 'length', label: `compter ${MAX_PASSWORD_CHARS} caractères au plus`, met: typed && !p.tooLong },
    ];
    if (p.containsEmail !== null) {
      out.push({ id: 'email', label: 'ne pas contenir votre adresse e-mail', met: typed && !p.containsEmail });
    }
    return out;
  });

  protected readonly summary = computed(() =>
    this.rules().every((r) => r.met) ? 'Le mot de passe respecte les règles vérifiables ici.' : '',
  );
}
