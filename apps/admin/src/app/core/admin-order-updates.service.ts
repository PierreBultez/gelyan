import { Service, signal } from '@angular/core';

@Service()
export class AdminOrderUpdatesService {
  private readonly version = signal(0);
  readonly revision = this.version.asReadonly();

  notify(): void {
    this.version.update((version) => version + 1);
  }
}
