import { computed, inject, Service, signal } from '@angular/core';
import {
  type AdminScopeChannelDto,
  GelyanAPIService,
  type GetAdminConfigValuesParams,
  type ScopeLevel,
} from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

export interface SelectedAdminScope {
  readonly key: string;
  readonly scopeType: ScopeLevel;
  readonly scopeId: string | null;
  readonly label: string;
}

const GLOBAL_SCOPE: SelectedAdminScope = {
  key: 'global',
  scopeType: 'global',
  scopeId: null,
  label: 'Global (tous canaux & boutiques)',
};

@Service()
export class AdminScopeService {
  private readonly api = inject(GelyanAPIService);

  private readonly _channels = signal<readonly AdminScopeChannelDto[]>([]);
  private readonly _loaded = signal(false);
  private readonly _selectedKey = signal<string>('global');
  /** Working store chosen in the sidebar switcher (README §4.2), independent of the settings scope. */
  private readonly _workingStoreId = signal<string | null>(null);

  readonly channels = this._channels.asReadonly();
  readonly loaded = this._loaded.asReadonly();
  readonly allStores = computed(() => this._channels().flatMap((c) => c.stores));
  /** Store used by catalog screens: the sidebar choice, else the default store. */
  readonly workingStore = computed(() => {
    const stores = this.allStores();
    const id = this._workingStoreId();
    return stores.find((s) => s.id === id) ?? stores.find((s) => s.is_default) ?? stores[0] ?? null;
  });
  readonly activeStore = computed(() => {
    const scope = this.selectedScope();
    const stores = this.allStores();
    if (scope.scopeType === 'store' && scope.scopeId) {
      return stores.find((s) => s.id === scope.scopeId) ?? stores[0] ?? null;
    }
    if (scope.scopeType === 'channel' && scope.scopeId) {
      const ch = this._channels().find((c) => c.id === scope.scopeId);
      if (ch && ch.stores.length > 0) {
        return ch.stores.find((s) => s.is_default) ?? ch.stores[0] ?? null;
      }
    }
    return this.workingStore();
  });
  readonly activeChannel = computed(() => {
    const scope = this.selectedScope();
    const channels = this._channels();
    if (scope.scopeType === 'channel' && scope.scopeId) {
      return channels.find((c) => c.id === scope.scopeId) ?? channels[0] ?? null;
    }
    const store = this.activeStore();
    if (store) {
      return channels.find((c) => c.id === store.channel_id) ?? channels[0] ?? null;
    }
    return channels[0] ?? null;
  });

  readonly options = computed<readonly SelectedAdminScope[]>(() => {
    const items: SelectedAdminScope[] = [GLOBAL_SCOPE];
    for (const channel of this._channels()) {
      items.push({
        key: `channel:${channel.id}`,
        scopeType: 'channel',
        scopeId: channel.id,
        label: `Canal · ${channel.name} (${channel.code})`,
      });
      for (const store of channel.stores) {
        items.push({
          key: `store:${store.id}`,
          scopeType: 'store',
          scopeId: store.id,
          label: `↳ Boutique · ${store.name} (${store.locale})`,
        });
      }
    }
    return items;
  });

  readonly selectedScope = computed<SelectedAdminScope>(() => {
    const currentKey = this._selectedKey();
    return this.options().find((opt) => opt.key === currentKey) ?? GLOBAL_SCOPE;
  });

  readonly configQueryParams = computed<GetAdminConfigValuesParams>(() => {
    const scope = this.selectedScope();
    return scope.scopeId
      ? { scope_type: scope.scopeType, scope_id: scope.scopeId }
      : { scope_type: scope.scopeType };
  });

  async loadScopes(force = false): Promise<void> {
    if (this._loaded() && !force) {
      return;
    }
    try {
      const res = await firstValueFrom(this.api.listAdminScopes());
      this._channels.set(res.channels);
      this._loaded.set(true);
    } catch {
      this._channels.set([]);
    }
  }

  selectScopeKey(key: string): void {
    this._selectedKey.set(key);
  }

  selectWorkingStore(storeId: string): void {
    this._workingStoreId.set(storeId);
  }

  reset(): void {
    this._channels.set([]);
    this._loaded.set(false);
    this._selectedKey.set('global');
    this._workingStoreId.set(null);
  }
}
