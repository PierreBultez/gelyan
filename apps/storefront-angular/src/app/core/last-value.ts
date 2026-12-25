import { type Resource, type Signal, linkedSignal } from '@angular/core';

/**
 * Last good answer of a resource: it stays while the resource is asked again, and when that new
 * request fails. `usable` refuses an answer that has nothing to show.
 */
export function lastValue<T>(resource: Resource<T | undefined>, usable: (value: T) => boolean = () => true): Signal<T | undefined> {
  return linkedSignal<T | undefined, T | undefined>({
    source: () => {
      const value = resource.hasValue() ? resource.value() : undefined;
      return value && usable(value) ? value : undefined;
    },
    computation: (value, previous) => value ?? previous?.value,
  }).asReadonly();
}
