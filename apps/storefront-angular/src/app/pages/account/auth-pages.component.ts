import { Component, DestroyRef, ElementRef, afterNextRender, inject, signal } from '@angular/core';
import { FormField, FormRoot, email, form, maxLength, required, validate } from '@angular/forms/signals';
import { ActivatedRoute, Router, RouterLink } from '@angular/router';
import { GelyanAPIService, type SignedInDto } from '@gelyan/sdk-angular';
import { type Observable, firstValueFrom } from 'rxjs';

import { AccountService } from '../../core/account.service';
import { onLinkToken, policyMessage } from '../../core/account-text';
import { localViolations } from '../../core/password-policy';
import { problemOf } from '../../core/problem';
import { SeoService } from '../../core/seo.service';
import { describedBy, FieldComponent } from '../../ui/field.component';
import { PasswordChecklistComponent } from '../../ui/password-checklist.component';

/** Where to go after signing in: only our own account, cart and checkout pages. */
export function safeReturn(raw: string | null | undefined): string {
  if (!raw || !raw.startsWith('/') || raw.startsWith('//')) return '/compte';
  return ['/compte', '/cart', '/checkout', '/suivi-commande'].some((p) => raw === p || raw.startsWith(`${p}/`) || raw.startsWith(`${p}?`))
    ? raw
    : '/compte';
}

/** « Réessayez dans 2 minutes. » from the `429` problem. */
function retryMessage(err: unknown): string {
  const problem = problemOf(err);
  const seconds = Number(problem?.extensions['retry_after_seconds']);
  if (!Number.isFinite(seconds) || seconds <= 0) {
    return 'Trop de tentatives. Patientez quelques minutes, puis réessayez.';
  }
  const minutes = Math.max(1, Math.ceil(seconds / 60));
  return `Trop de tentatives. Réessayez dans ${minutes} minute${minutes > 1 ? 's' : ''}.`;
}

/** Common behaviour: one live error line, focus moved to it, no double submit. */
abstract class AccountForm {
  protected readonly api = inject(GelyanAPIService);
  protected readonly account = inject(AccountService);
  protected readonly router = inject(Router);
  protected readonly route = inject(ActivatedRoute);
  private readonly host = inject<ElementRef<HTMLElement>>(ElementRef);
  protected readonly error = signal('');
  protected readonly busy = signal(false);
  protected readonly announced = signal(false);
  protected readonly describedBy = describedBy;

  protected focus(id: string): void {
    requestAnimationFrame(() => this.host.nativeElement.querySelector<HTMLElement>(`#${id}`)?.focus());
  }

  protected invalid(): void {
    this.announced.set(true);
    this.error.set('Vérifiez les champs signalés.');
    this.focus('account-error');
  }

  protected async guard(work: () => Promise<void>, onError: (err: unknown) => string): Promise<void> {
    if (this.busy()) return;
    this.busy.set(true);
    this.error.set('');
    try {
      await work();
    } catch (err) {
      this.error.set(onError(err));
      this.focus('account-error');
    } finally {
      this.busy.set(false);
    }
  }

  protected async signIn(call: Observable<SignedInDto>, to: string): Promise<void> {
    const result = await firstValueFrom(call);
    await this.account.applySignIn(result);
    await this.router.navigateByUrl(to);
  }
}

const ERROR_LINE = `
  @if (error()) {
    <p id="account-error" class="kp-error" role="alert" tabindex="-1">{{ error() }}</p>
  }`;

// ---------------------------------------------------------------------------
// Sign-in
// ---------------------------------------------------------------------------

@Component({
  selector: 'gelyan-sign-in-page',
  imports: [FormRoot, FormField, RouterLink, FieldComponent],
  template: `
    <section class="kp-section kp-stack mx-auto max-w-[32rem] gap-5" aria-labelledby="signin-title">
      <h1 id="signin-title" class="kp-h1">Se connecter</h1>
      <form class="kp-stack gap-4" [formRoot]="signin" novalidate>
        ${ERROR_LINE}
        @if (unverified()) {
          <div class="kp-stack gap-2" data-testid="signin-unverified">
            <p>Confirmez d’abord votre adresse e-mail avec le lien que nous vous avons envoyé.</p>
            <button class="kp-btn kp-btn--secondary self-start" type="button" [disabled]="resending()" (click)="resend()">Renvoyer le lien</button>
            <p role="status" data-testid="resend-status">
              @if (resent() === 'sent') { Si un compte attend une confirmation, un nouveau lien vient d’être envoyé. }
            </p>
            @if (resent() === 'failed') {
              <p class="kp-error" role="alert" data-testid="resend-error">La demande n’a pas pu être envoyée. Vérifiez votre connexion, puis réessayez.</p>
            }
          </div>
        }
        <kp-field label="Adresse e-mail" for="signin-email"
                  [error]="announced() && signin.email().invalid() ? 'Indiquez une adresse e-mail valide.' : null">
          <input id="signin-email" class="kp-input w-full" type="email" autocomplete="username"
                 [formField]="signin.email"
                 [attr.aria-invalid]="announced() && signin.email().invalid() ? 'true' : null"
                 [attr.aria-describedby]="describedBy('signin-email', false, announced() && signin.email().invalid() ? 'x' : null)" />
        </kp-field>
        <kp-field label="Mot de passe" for="signin-password"
                  [error]="announced() && signin.password().invalid() ? 'Indiquez votre mot de passe.' : null">
          <input id="signin-password" class="kp-input w-full" type="password" autocomplete="current-password"
                 [formField]="signin.password"
                 [attr.aria-invalid]="announced() && signin.password().invalid() ? 'true' : null"
                 [attr.aria-describedby]="describedBy('signin-password', false, announced() && signin.password().invalid() ? 'x' : null)" />
        </kp-field>
        <button class="kp-btn kp-btn--primary self-start" type="submit" [disabled]="busy()">Se connecter</button>
      </form>
      <p><a class="kp-link" routerLink="/compte/mot-de-passe-oublie">Mot de passe oublié ?</a></p>
      <p>Pas encore de compte ? <a class="kp-link" routerLink="/compte/inscription">Créer un compte</a></p>
      <p class="kp-sm">Vous avez commandé sans compte ? <a class="kp-link" routerLink="/suivi-commande">Suivre une commande</a></p>
    </section>
  `,
})
export class SignInPageComponent extends AccountForm {
  protected readonly model = signal({ email: '', password: '' });
  protected readonly unverified = signal(false);
  protected readonly resent = signal<'idle' | 'sent' | 'failed'>('idle');
  protected readonly resending = signal(false);
  protected readonly signin = form(this.model, (v) => {
    required(v.email);
    email(v.email);
    required(v.password);
  }, {
    submission: { action: async () => this.submit(), onInvalid: () => this.invalid() },
  });

  constructor() {
    super();
    inject(SeoService).setPage({ title: 'Se connecter', noindex: true });
  }

  private async submit(): Promise<void> {
    this.unverified.set(false);
    const { email: address, password } = this.model();
    const to = safeReturn(this.route.snapshot.queryParamMap.get('retour'));
    await this.guard(
      () => this.signIn(this.api.loginCustomer({ email: address, password }, undefined, { transferCache: false }), to),
      (err) => {
        const problem = problemOf(err);
        if (problem?.code === 'email_not_verified') {
          this.unverified.set(true);
          return 'Votre adresse e-mail n’est pas encore confirmée.';
        }
        if (problem?.status === 429) return retryMessage(err);
        if (problem?.code === 'invalid_credentials') return 'Adresse e-mail ou mot de passe incorrect.';
        return 'La connexion n’a pas abouti. Réessayez dans un instant.';
      },
    );
  }

  protected async resend(): Promise<void> {
    // Generic message only once the shop accepted the request (202): a transport failure or an
    // error is reported so the customer does not wait for a link that will not come.
    this.resending.set(true);
    this.resent.set('idle');
    try {
      await firstValueFrom(this.api.resendCustomerVerification({ email: this.model().email }));
      this.resent.set('sent');
    } catch {
      this.resent.set('failed');
    } finally {
      this.resending.set(false);
    }
  }
}

// ---------------------------------------------------------------------------
// Registration
// ---------------------------------------------------------------------------

@Component({
  selector: 'gelyan-register-page',
  imports: [FormRoot, FormField, RouterLink, FieldComponent, PasswordChecklistComponent],
  template: `
    <section class="kp-section kp-stack mx-auto max-w-[36rem] gap-5" aria-labelledby="register-title">
      <h1 id="register-title" class="kp-h1">Créer un compte</h1>
      @if (done()) {
        <div id="register-done" class="kp-stack gap-3" role="status" tabindex="-1" data-testid="register-done">
          <p>Merci. Si cette adresse n’a pas encore de compte, vous allez recevoir un lien pour la confirmer.
             Il reste valable 24 heures.</p>
          <p class="kp-sm">Sans message dans quelques minutes, vérifiez vos courriers indésirables.</p>
        </div>
      } @else {
        <p>Un compte vous permet de retrouver vos commandes, vos factures et vos adresses.</p>
        <form class="kp-stack gap-4" [formRoot]="register" novalidate>
          ${ERROR_LINE}
          <div class="grid gap-4 sm:grid-cols-2">
            <kp-field label="Prénom" for="reg-first"
                      [error]="announced() && register.first_name().invalid() ? 'Indiquez votre prénom.' : null">
              <input id="reg-first" class="kp-input w-full" autocomplete="given-name" [formField]="register.first_name"
                     [attr.aria-invalid]="announced() && register.first_name().invalid() ? 'true' : null"
                     [attr.aria-describedby]="describedBy('reg-first', false, announced() && register.first_name().invalid() ? 'x' : null)" />
            </kp-field>
            <kp-field label="Nom" for="reg-last"
                      [error]="announced() && register.last_name().invalid() ? 'Indiquez votre nom.' : null">
              <input id="reg-last" class="kp-input w-full" autocomplete="family-name" [formField]="register.last_name"
                     [attr.aria-invalid]="announced() && register.last_name().invalid() ? 'true' : null"
                     [attr.aria-describedby]="describedBy('reg-last', false, announced() && register.last_name().invalid() ? 'x' : null)" />
            </kp-field>
          </div>
          <kp-field label="Adresse e-mail" for="reg-email"
                    [error]="announced() && register.email().invalid() ? 'Indiquez une adresse e-mail valide.' : null">
            <input id="reg-email" class="kp-input w-full" type="email" autocomplete="email" [formField]="register.email"
                   [attr.aria-invalid]="announced() && register.email().invalid() ? 'true' : null"
                   [attr.aria-describedby]="describedBy('reg-email', false, announced() && register.email().invalid() ? 'x' : null)" />
          </kp-field>
          <kp-field label="Mot de passe" for="reg-password" [error]="passwordError()">
            <input id="reg-password" class="kp-input w-full" type="password" autocomplete="new-password"
                   [formField]="register.password"
                   [attr.aria-invalid]="passwordError() ? 'true' : null"
                   [attr.aria-describedby]="describedBy('reg-password', true, passwordError())" />
            <kp-password-checklist for="reg-password" [password]="model().password" [email]="model().email || null" />
          </kp-field>
          <kp-field label="Société" for="reg-company" [optional]="true">
            <input id="reg-company" class="kp-input w-full" autocomplete="organization" [formField]="register.company_name" />
          </kp-field>
          <p class="kp-sm">
            Vos données servent à gérer votre compte et vos commandes.
            <a class="kp-link" routerLink="/legal/donnees-personnelles">En savoir plus sur vos données</a>.
          </p>
          <button class="kp-btn kp-btn--primary self-start" type="submit" [disabled]="busy()">Créer mon compte</button>
        </form>
        <p>Déjà un compte ? <a class="kp-link" routerLink="/compte/connexion">Se connecter</a></p>
      }
    </section>
  `,
})
export class RegisterPageComponent extends AccountForm {
  protected readonly policyError = signal<string | null>(null);
  protected readonly done = signal(false);
  protected readonly model = signal({
    first_name: '', last_name: '', email: '', password: '', company_name: '',
  });
  protected readonly register = form(this.model, (v) => {
    required(v.first_name);
    required(v.last_name);
    maxLength(v.first_name, 100);
    maxLength(v.last_name, 100);
    required(v.email);
    email(v.email);
    required(v.password);
    validate(v.password, ({ value, valueOf }) =>
      localViolations(value(), valueOf(v.email)).length > 0 ? { kind: 'password_policy' } : undefined);
    maxLength(v.company_name, 200);
  }, {
    submission: { action: async () => this.submit(), onInvalid: () => this.invalid() },
  });

  constructor() {
    super();
    inject(SeoService).setPage({ title: 'Créer un compte', noindex: true });
    // The confirmation page passes the address in the navigation state, never in the URL.
    const prefill = offerState()?.email;
    if (typeof prefill === 'string' && prefill) this.model.update((m) => ({ ...m, email: prefill }));
  }

  protected passwordError(): string | null {
    if (this.policyError()) return this.policyError();
    const m = this.model();
    return this.announced() && this.register.password().invalid() ? policyMessage(localViolations(m.password, m.email)) : null;
  }

  private async submit(): Promise<void> {
    this.policyError.set(null);
    const m = this.model();
    const offer = offerState();
    await this.guard(
      async () => {
        await firstValueFrom(this.api.registerCustomer({
          email: m.email,
          password: m.password,
          first_name: m.first_name,
          last_name: m.last_name,
          company_name: m.company_name.trim() || null,
          order_id: offer?.orderId ?? null,
          order_token: offer?.orderToken ?? null,
        }));
        this.done.set(true);
        this.focus('register-done');
      },
      (err) => {
        const problem = problemOf(err);
        if (problem?.code === 'password_policy_violation') {
          this.policyError.set(policyMessage(problem.extensions['rules']));
          return 'Choisissez un autre mot de passe.';
        }
        if (problem?.status === 429) return retryMessage(err);
        if (problem?.status === 422) return 'Vérifiez les informations saisies.';
        return 'La création du compte n’a pas abouti. Réessayez dans un instant.';
      },
    );
  }
}

/** Account offer carried by the confirmation page in `history.state` (absent on the server). */
interface OfferState {
  email?: string;
  orderId?: string;
  orderToken?: string;
}

function offerState(): OfferState | null {
  if (typeof history === 'undefined' || !history.state || typeof history.state !== 'object') return null;
  return history.state as OfferState;
}

// ---------------------------------------------------------------------------
// Forgotten password
// ---------------------------------------------------------------------------

@Component({
  selector: 'gelyan-forgot-password-page',
  imports: [FormRoot, FormField, RouterLink, FieldComponent],
  template: `
    <section class="kp-section kp-stack mx-auto max-w-[32rem] gap-5" aria-labelledby="forgot-title">
      <h1 id="forgot-title" class="kp-h1">Mot de passe oublié</h1>
      @if (done()) {
        <p id="forgot-done" role="status" tabindex="-1" data-testid="forgot-done">
          Si un compte existe pour cette adresse, un lien vient d’être envoyé. Il reste valable une heure et ne sert qu’une fois.
        </p>
      } @else {
        <form class="kp-stack gap-4" [formRoot]="forgot" novalidate>
          ${ERROR_LINE}
          <kp-field label="Adresse e-mail" for="forgot-email"
                    [error]="announced() && forgot.email().invalid() ? 'Indiquez une adresse e-mail valide.' : null">
            <input id="forgot-email" class="kp-input w-full" type="email" autocomplete="email" [formField]="forgot.email"
                   [attr.aria-invalid]="announced() && forgot.email().invalid() ? 'true' : null"
                   [attr.aria-describedby]="describedBy('forgot-email', false, announced() && forgot.email().invalid() ? 'x' : null)" />
          </kp-field>
          <button class="kp-btn kp-btn--primary self-start" type="submit" [disabled]="busy()">Recevoir un lien</button>
        </form>
      }
      <p><a class="kp-link" routerLink="/compte/connexion">Retour à la connexion</a></p>
    </section>
  `,
})
export class ForgotPasswordPageComponent extends AccountForm {
  protected readonly done = signal(false);
  protected readonly model = signal({ email: '' });
  protected readonly forgot = form(this.model, (v) => {
    required(v.email);
    email(v.email);
  }, {
    submission: { action: async () => this.submit(), onInvalid: () => this.invalid() },
  });

  constructor() {
    super();
    inject(SeoService).setPage({ title: 'Mot de passe oublié', noindex: true });
  }

  private async submit(): Promise<void> {
    await this.guard(
      async () => {
        await firstValueFrom(this.api.requestCustomerPasswordReset({ email: this.model().email }));
        this.done.set(true);
        this.focus('forgot-done');
      },
      (err) => (problemOf(err)?.status === 429 ? retryMessage(err) : 'La demande n’a pas abouti. Réessayez dans un instant.'),
    );
  }
}

// ---------------------------------------------------------------------------
// Link pages (fragment credential, explicit button)
// ---------------------------------------------------------------------------

/** Reads `#t=` once rendered in the browser; `missing` when the link has no usable token. */
abstract class LinkPage extends AccountForm {
  protected readonly link = signal<'idle' | 'missing'>('idle');
  protected token: string | null = null;

  constructor(title: string) {
    super();
    inject(SeoService).setPage({ title, noindex: true });
    const destroyRef = inject(DestroyRef);
    afterNextRender(() =>
      onLinkToken(destroyRef, (token) => {
        this.token = token;
        this.link.set(token ? 'idle' : 'missing');
      }),
    );
  }

  protected linkError(err: unknown, conflict?: string): string {
    const problem = problemOf(err);
    if (problem?.code === 'token_invalid') {
      this.link.set('missing');
      return '';
    }
    if (problem?.code === 'email_change_conflict' && conflict) return conflict;
    if (problem?.status === 429) return retryMessage(err);
    return 'L’opération n’a pas abouti. Réessayez dans un instant.';
  }
}

const EXPIRED_TEXT = `<p>Ce lien n’est plus valable : il a expiré, a déjà servi ou a été remplacé par un lien plus récent.</p>`;
const EXPIRED_VERIFY = `
  <div class="kp-stack gap-3" role="alert" data-testid="link-invalid">${EXPIRED_TEXT}
    <a class="kp-link self-start" routerLink="/compte/connexion">Se connecter pour recevoir un nouveau lien</a>
  </div>`;
const EXPIRED_EMAIL = `
  <div class="kp-stack gap-3" role="alert" data-testid="link-invalid">${EXPIRED_TEXT}
    <a class="kp-link self-start" routerLink="/compte/informations">Demander un nouveau changement</a>
  </div>`;
const EXPIRED_RESET = `
  <div class="kp-stack gap-3" role="alert" data-testid="link-invalid">${EXPIRED_TEXT}
    <a class="kp-link self-start" routerLink="/compte/mot-de-passe-oublie">Recevoir un nouveau lien</a>
  </div>`;

@Component({
  selector: 'gelyan-verify-email-page',
  imports: [FormRoot, FormField, RouterLink, FieldComponent],
  template: `
    <section class="kp-section kp-stack mx-auto max-w-[32rem] gap-5" aria-labelledby="verify-title">
      <h1 id="verify-title" class="kp-h1">Confirmer mon adresse e-mail</h1>
      @if (link() === 'missing') {
        ${EXPIRED_VERIFY}
      } @else {
        <form class="kp-stack gap-4" [formRoot]="verify" novalidate>
          <p>Saisissez le mot de passe choisi à l’inscription pour activer votre compte. Vous serez connecté ensuite.</p>
          ${ERROR_LINE}
          <kp-field label="Mot de passe" for="verify-password"
                    [error]="announced() && verify.password().invalid() ? 'Indiquez votre mot de passe.' : null">
            <input id="verify-password" class="kp-input w-full" type="password" autocomplete="current-password"
                   [formField]="verify.password"
                   [attr.aria-invalid]="announced() && verify.password().invalid() ? 'true' : null"
                   [attr.aria-describedby]="describedBy('verify-password', false, announced() && verify.password().invalid() ? 'x' : null)" />
          </kp-field>
          <button class="kp-btn kp-btn--primary self-start" type="submit" [disabled]="busy()">Confirmer mon adresse</button>
        </form>
        <p class="kp-sm">Vous n’avez pas créé ce compte ou vous avez oublié le mot de passe ?
          <a class="kp-link" routerLink="/compte/mot-de-passe-oublie">Choisir un nouveau mot de passe</a></p>
      }
    </section>
  `,
})
export class VerifyEmailPageComponent extends LinkPage {
  protected readonly model = signal({ password: '' });
  protected readonly verify = form(this.model, (v) => {
    required(v.password);
  }, {
    submission: { action: async () => this.confirm(), onInvalid: () => this.invalid() },
  });

  constructor() {
    super('Confirmer mon adresse e-mail');
  }

  private async confirm(): Promise<void> {
    const token = this.token;
    if (!token) return;
    await this.guard(
      () => this.signIn(
        this.api.verifyCustomerEmail({ token, password: this.model().password }, undefined, { transferCache: false }),
        '/compte',
      ),
      (err) => problemOf(err)?.code === 'invalid_credentials'
        ? 'Mot de passe incorrect. Le lien reste valable : réessayez.'
        : this.linkError(err),
    );
  }
}

@Component({
  selector: 'gelyan-confirm-email-change-page',
  imports: [FormRoot, FormField, RouterLink, FieldComponent],
  template: `
    <section class="kp-section kp-stack mx-auto max-w-[32rem] gap-5" aria-labelledby="confirm-email-title">
      <h1 id="confirm-email-title" class="kp-h1">Confirmer ma nouvelle adresse</h1>
      @if (link() === 'missing') {
        ${EXPIRED_EMAIL}
      } @else {
        <form class="kp-stack gap-4" [formRoot]="confirmation" novalidate>
          <p>Saisissez le mot de passe de votre compte pour utiliser cette adresse e-mail. Vos autres sessions seront fermées.</p>
          ${ERROR_LINE}
          <kp-field label="Mot de passe" for="email-change-password"
                    [error]="announced() && confirmation.password().invalid() ? 'Indiquez votre mot de passe.' : null">
            <input id="email-change-password" class="kp-input w-full" type="password" autocomplete="current-password"
                   [formField]="confirmation.password"
                   [attr.aria-invalid]="announced() && confirmation.password().invalid() ? 'true' : null"
                   [attr.aria-describedby]="describedBy('email-change-password', false, announced() && confirmation.password().invalid() ? 'x' : null)" />
          </kp-field>
          <button class="kp-btn kp-btn--primary self-start" type="submit" [disabled]="busy()">Confirmer ma nouvelle adresse</button>
        </form>
        <p class="kp-sm">Vous n’avez pas demandé ce changement ? Ignorez ce lien : rien ne change sans le mot de passe du compte.</p>
      }
    </section>
  `,
})
export class ConfirmEmailChangePageComponent extends LinkPage {
  protected readonly model = signal({ password: '' });
  protected readonly confirmation = form(this.model, (v) => {
    required(v.password);
  }, {
    submission: { action: async () => this.confirm(), onInvalid: () => this.invalid() },
  });

  constructor() {
    super('Confirmer ma nouvelle adresse');
  }

  private async confirm(): Promise<void> {
    const token = this.token;
    if (!token) return;
    await this.guard(
      () => this.signIn(
        this.api.confirmCustomerEmailChange({ token, password: this.model().password }, undefined, { transferCache: false }),
        '/compte/informations',
      ),
      (err) => problemOf(err)?.code === 'invalid_credentials'
        ? 'Mot de passe incorrect. Le lien reste valable : réessayez.'
        : this.linkError(err, 'Cette adresse est déjà utilisée par un autre compte. Votre adresse actuelle reste inchangée.'),
    );
  }
}

@Component({
  selector: 'gelyan-reset-password-page',
  imports: [FormRoot, FormField, RouterLink, FieldComponent, PasswordChecklistComponent],
  template: `
    <section class="kp-section kp-stack mx-auto max-w-[32rem] gap-5" aria-labelledby="reset-title">
      <h1 id="reset-title" class="kp-h1">Choisir un nouveau mot de passe</h1>
      @if (link() === 'missing') {
        ${EXPIRED_RESET}
      } @else {
        <form class="kp-stack gap-4" [formRoot]="reset" novalidate>
          ${ERROR_LINE}
          <kp-field label="Nouveau mot de passe" for="reset-password" [error]="passwordError()">
            <input id="reset-password" class="kp-input w-full" type="password" autocomplete="new-password"
                   [formField]="reset.password"
                   [attr.aria-invalid]="passwordError() ? 'true' : null"
                   [attr.aria-describedby]="describedBy('reset-password', true, passwordError())" />
            <kp-password-checklist for="reset-password" [password]="model().password" />
          </kp-field>
          <p class="kp-sm">Toutes vos sessions ouvertes seront fermées.</p>
          <button class="kp-btn kp-btn--primary self-start" type="submit" [disabled]="busy()">Enregistrer</button>
        </form>
      }
    </section>
  `,
})
export class ResetPasswordPageComponent extends LinkPage {
  protected readonly policyError = signal<string | null>(null);
  protected readonly model = signal({ password: '' });
  protected readonly reset = form(this.model, (v) => {
    required(v.password);
    validate(v.password, ({ value }) => localViolations(value()).length > 0 ? { kind: 'password_policy' } : undefined);
  }, {
    submission: { action: async () => this.submit(), onInvalid: () => this.invalid() },
  });

  constructor() {
    super('Choisir un nouveau mot de passe');
  }

  protected passwordError(): string | null {
    if (this.policyError()) return this.policyError();
    return this.announced() && this.reset.password().invalid() ? policyMessage(localViolations(this.model().password)) : null;
  }

  private async submit(): Promise<void> {
    const token = this.token;
    if (!token) return;
    this.policyError.set(null);
    await this.guard(
      () => this.signIn(
        this.api.confirmCustomerPasswordReset({ token, new_password: this.model().password }, undefined, { transferCache: false }),
        '/compte',
      ),
      (err) => {
        const problem = problemOf(err);
        if (problem?.code === 'password_policy_violation') {
          this.policyError.set(policyMessage(problem.extensions['rules']));
          return 'Choisissez un autre mot de passe.';
        }
        return this.linkError(err);
      },
    );
  }
}
