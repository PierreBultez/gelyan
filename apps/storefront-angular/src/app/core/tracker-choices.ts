import { DestroyRef, Service, afterNextRender, inject, signal } from '@angular/core';
import { takeUntilDestroyed } from '@angular/core/rxjs-interop';
import { NavigationEnd, Router } from '@angular/router';

export const CHOICE_LIFETIME = 183 * 24 * 60 * 60 * 1000;

const OPTIONAL = [
  { id: 'audience', label: 'Mesure d’audience', detail: 'Compter les visites des pages publiques de la boutique.' },
  { id: 'catalog', label: 'Analyse du catalogue', detail: 'Mesurer les consultations des fiches produit.' },
] as const;

type Purpose = (typeof OPTIONAL)[number];
type Id = Purpose['id'];
type Setting = Purpose & {
  version: string; operator: string; recipients: string; transfers: string; retention: string; policy: string;
};
type Decision = { version: string; allowed: boolean; at: number };
const preference = (id: Id) => 'kopang_choice_' + id;

export function readDecision(raw: string | null, version: string, now: number): Decision | null {
  try {
    const value = JSON.parse(raw ?? 'null') as Partial<Decision> | null;
    if (value?.version === version && typeof value.allowed === 'boolean' &&
        typeof value.at === 'number' && value.at <= now && now - value.at < CHOICE_LIFETIME) {
      return { version, allowed: value.allowed, at: value.at };
    }
  } catch { /* Corrupt preferences never authorise collection. */ }
  return null;
}

/** One isolated first-party worker per approved purpose. No route, URL, identity,
 * order, cart or capability is sent to it. Only public catalogue views qualify. */
@Service()
export class TrackerChoices {
  private readonly router = inject(Router);
  private readonly destroy = inject(DestroyRef);
  private readonly workers = new Map<Id, Worker>();
  private readonly lastView = new Map<Id, string>();
  private readonly decisions = new Map<Id, Decision>();
  private timer?: number;
  private returnFocus?: HTMLElement;
  readonly purposes = signal<Setting[]>([]);
  readonly visible = signal(false);
  readonly announcement = signal('');
  readonly selected = signal<Record<Id, boolean>>({ audience: false, catalog: false });

  constructor() {
    afterNextRender(() => {
      const enabled: Setting[] = [];
      for (const purpose of OPTIONAL) {
        const meta = document.querySelector<HTMLMetaElement>('meta[name="gelyan-' + purpose.id + '"]');
        if (meta?.content && meta.dataset['notice']) {
          const notice = JSON.parse(decodeURIComponent(meta.dataset['notice']));
          enabled.push({ ...notice, ...purpose, version: meta.content });
        } else {
          this.clear(purpose.id);
          this.forget(purpose.id);
        }
      }
      this.purposes.set(enabled);
      if (!enabled.length) return;
      this.restore();
      const storage = (event: StorageEvent) => {
        if (!event.key || enabled.some(p => preference(p.id) === event.key)) this.restore();
      };
      window.addEventListener('storage', storage);
      window.addEventListener('pageshow', this.restoreOnReturn);
      this.router.events.pipe(takeUntilDestroyed(this.destroy)).subscribe(event => {
        if (event instanceof NavigationEnd) this.collect();
      });
      this.destroy.onDestroy(() => {
        window.removeEventListener('storage', storage);
        window.removeEventListener('pageshow', this.restoreOnReturn);
        window.clearTimeout(this.timer);
        for (const worker of this.workers.values()) worker.terminate();
      });
    });
  }

  private readonly restoreOnReturn = (event: PageTransitionEvent) => {
    if (event.persisted) this.restore();
  };

  private restore(): void {
    this.decisions.clear();
    for (const purpose of this.purposes()) {
      let raw = null;
      try { raw = localStorage.getItem(preference(purpose.id)); } catch { /* no permission */ }
      const decision = readDecision(raw, purpose.version, Date.now());
      if (decision) this.decisions.set(purpose.id, decision);
      else {
        this.clear(purpose.id);
        if (raw !== null) this.forget(purpose.id);
      }
    }
    this.resetSelection();
    this.visible.set(this.decisions.size !== this.purposes().length);
    this.collect();
  }

  open(): void {
    this.returnFocus = document.activeElement instanceof HTMLElement ? document.activeElement : undefined;
    this.resetSelection();
    this.announcement.set('');
    this.visible.set(true);
    requestAnimationFrame(() => document.getElementById('kp-choice-title')?.focus());
  }

  private resetSelection(): void {
    this.selected.set({
      audience: this.decisions.get('audience')?.allowed === true,
      catalog: this.decisions.get('catalog')?.allowed === true,
    });
  }

  toggle(id: Id): void {
    this.selected.update(value => ({ ...value, [id]: !value[id] }));
  }

  save(all?: boolean): void {
    for (const { id, version } of this.purposes()) {
      const decision = { version, allowed: all ?? this.selected()[id], at: Date.now() };
      this.decisions.set(id, decision);
      try {
        localStorage.removeItem(preference(id));
        localStorage.setItem(preference(id), JSON.stringify(decision));
      } catch { /* The in-memory decision applies only to this document. */ }
    }
    this.visible.set(false);
    this.collect();
    this.announcement.set(all === false ? 'Tous les traceurs facultatifs sont refusés.' : 'Vos choix de cookies sont enregistrés.');
    const target = this.returnFocus?.isConnected ? this.returnFocus : document.getElementById('contenu');
    target?.focus();
    this.returnFocus = undefined;
  }

  private forget(id: Id): void {
    try { localStorage.removeItem(preference(id)); } catch { /* Storage disabled. */ }
  }

  private stop(id: Id): void {
    this.workers.get(id)?.terminate();
    this.workers.delete(id);
    this.lastView.delete(id);
  }

  private clear(id: Id): void {
    this.stop(id);
    const key = 'kp_' + id;
    try {
      document.cookie = key + '=; Path=/trackers/' + id + '/; Max-Age=0; SameSite=Lax';
    } catch { /* Cookies disabled. */ }
    try { localStorage.removeItem(key); } catch { /* Storage disabled. */ }
    // Remove legacy purpose-scoped stores without touching the cart or other purposes.
    try { void window.caches?.delete(key).catch(() => undefined); } catch { /* Storage disabled. */ }
    try { window.indexedDB?.deleteDatabase(key); } catch { /* Storage disabled. */ }
  }

  private collect(): void {
    const path = location.pathname;
    const product = path.startsWith('/p/');
    const publicPage = path === '/' || product || path.startsWith('/c/');
    window.clearTimeout(this.timer);
    let nextExpiry = Infinity;
    for (const { id } of this.purposes()) {
      const decision = this.decisions.get(id);
      const remaining = decision && decision.at + CHOICE_LIFETIME - Date.now();
      if (remaining !== undefined) nextExpiry = Math.min(nextExpiry, remaining);
      if (!decision?.allowed || !remaining || remaining < 0) {
        this.clear(id);
        continue;
      }
      if (!publicPage || (id === 'catalog' && !product)) {
        this.stop(id);
        continue;
      }
      try {
        let worker = this.workers.get(id);
        if (!worker) {
          worker = new Worker('/trackers/' + id + '/worker.js');
          this.workers.set(id, worker);
        }
        const key = 'kp_' + id;
        document.cookie = key + '=1; Path=/trackers/' + id + '/; SameSite=Lax; Max-Age=' + Math.floor(remaining / 1000)
          + (location.protocol === 'https:' ? '; Secure' : '');
        localStorage.setItem(key, '1');
        // SSR hydration, preference changes and expiry checks can all visit
        // this code for the same document without a new page view.
        if (this.lastView.get(id) !== path) {
          this.lastView.set(id, path);
          worker.postMessage('view');
        }
      } catch { this.clear(id); }
    }
    // Browser timers are signed 32-bit milliseconds. Recheck long lifetimes in stages.
    if (Number.isFinite(nextExpiry)) {
      this.timer = window.setTimeout(() => this.restore(), Math.min(2_000_000_000, Math.max(0, nextExpiry)));
    }
  }
}
