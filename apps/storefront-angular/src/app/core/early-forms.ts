import { DOCUMENT, isPlatformBrowser } from '@angular/common';
import {
  APP_BOOTSTRAP_LISTENER,
  ApplicationRef,
  type EnvironmentProviders,
  PLATFORM_ID,
  Service,
  afterEveryRender,
  inject,
  makeEnvironmentProviders,
  provideAppInitializer,
} from '@angular/core';

type Control = HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement;

/** Set by the inline script of `index.html`, which holds every submission from the first byte. */
interface EarlySubmit {
  form: HTMLFormElement | null;
  hold: (event: Event) => void;
}

function isControl(target: EventTarget | null): target is Control {
  return target instanceof HTMLInputElement
    || target instanceof HTMLTextAreaElement
    || target instanceof HTMLSelectElement;
}

function isToggle(control: Control): control is HTMLInputElement {
  return control instanceof HTMLInputElement && (control.type === 'checkbox' || control.type === 'radio');
}

/** Whether the visitor changed the control since the server rendered it. */
function isChanged(control: Control): boolean {
  if (control instanceof HTMLSelectElement) {
    const initial = [...control.options].findIndex((option) => option.defaultSelected);
    return control.selectedIndex !== Math.max(initial, 0);
  }
  return isToggle(control) ? control.checked !== control.defaultChecked : control.value !== control.defaultValue;
}

/** Same control in the server and browser renderings; only the number in `ng.form0.email` differs. */
function controlKey(control: Control): string {
  return control.id || control.name.replace(/^ng\.form\d+\./, '');
}

/**
 * Forms used between the first paint and hydration. Angular's event replay does not cover them:
 * - it records `submit` without cancelling the browser's own submission, and the replayed event
 *   stops at `FormRoot`'s `preventDefault()`, which throws during a replay;
 * - hydrating a `[formField]` writes the empty model over the text already typed.
 *
 * This gives the typed values back to the hydrated controls, then submits the held form once.
 * Some pages (CMS) render again instead of reusing the server's nodes: the matching control of
 * the new form then takes over.
 */
@Service()
export class EarlyForms {
  private readonly document = inject(DOCUMENT);
  private readonly typed = new Map<Control, string | boolean>();
  private stopListening: () => void = () => undefined;

  /** Runs before the first render, in an injection context. */
  start(): void {
    if (this.document.forms.length === 0) {
      // Browser-rendered page (account, checkout…): its forms are live as soon as they exist.
      this.finish();
      return;
    }
    for (const form of this.document.forms) {
      for (const element of form.elements) {
        if (isControl(element) && isChanged(element)) this.record(element);
      }
    }
    const onInput = ({ target }: Event) => {
      if (isControl(target) && target.form) this.record(target);
    };
    this.document.addEventListener('input', onInput, true);
    const render = afterEveryRender({ write: () => this.restore() });
    this.stopListening = () => {
      this.document.removeEventListener('input', onInput, true);
      render.destroy();
    };
  }

  /** The page is hydrated: controls and models agree on their own, submissions reach Angular. */
  finish(): void {
    this.stopListening();
    this.typed.clear();
    const view = this.document.defaultView as (Window & { gelyanEarlySubmit?: EarlySubmit }) | null;
    const early = view?.gelyanEarlySubmit;
    if (!view || !early) return;
    delete view.gelyanEarlySubmit;
    view.removeEventListener('submit', early.hold, true);
    if (early.form) this.currentForm(early.form)?.requestSubmit();
  }

  private currentForm(form: HTMLFormElement): HTMLFormElement | null {
    if (form.isConnected) return form;
    const control = [...form.elements].find(isControl);
    return (control && this.counterpart(control)?.form) ?? null;
  }

  /** The control that replaced a removed one, once it is rendered. */
  private counterpart(removed: Control): Control | undefined {
    const key = controlKey(removed);
    if (!key) return undefined;
    return [...this.document.forms]
      .flatMap((form) => [...form.elements])
      .filter(isControl)
      .find((control) => control.type === removed.type && controlKey(control) === key);
  }

  private record(control: Control): void {
    this.typed.set(control, isToggle(control) ? control.checked : control.value);
  }

  private restore(): void {
    for (const [typedIn, value] of this.typed) {
      const control = typedIn.isConnected ? typedIn : this.counterpart(typedIn);
      if (!control) continue;
      if (control !== typedIn) {
        this.typed.delete(typedIn);
        this.typed.set(control, value);
      }
      if (typeof value === 'boolean') {
        if (!isToggle(control) || control.checked === value) continue;
        control.checked = value;
      } else {
        if (control.value === value) continue;
        control.value = value;
      }
      control.dispatchEvent(new Event('input', { bubbles: true }));
    }
  }
}

export function provideEarlyForms(): EnvironmentProviders {
  return makeEnvironmentProviders([
    provideAppInitializer(() => {
      if (isPlatformBrowser(inject(PLATFORM_ID))) inject(EarlyForms).start();
    }),
    {
      provide: APP_BOOTSTRAP_LISTENER,
      multi: true,
      useFactory: () => {
        const app = inject(ApplicationRef);
        const forms = inject(EarlyForms);
        const browser = isPlatformBrowser(inject(PLATFORM_ID));
        return () => {
          if (browser) void app.whenStable().then(() => forms.finish());
        };
      },
    },
  ]);
}
