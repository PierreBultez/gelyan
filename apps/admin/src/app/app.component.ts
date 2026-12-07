import { Component, inject } from '@angular/core';
import { RouterOutlet } from '@angular/router';

import { AdminAuthService } from './core/admin-auth.service';
import { AdminShellComponent } from './shell/admin-shell.component';

/**
 * Root: signed-in pages render inside the Admin shell (sidebar, search palette, current admin);
 * the login page renders alone.
 */
@Component({
  selector: 'gelyan-admin-root',
  imports: [RouterOutlet, AdminShellComponent],
  host: { class: 'block h-full' },
  template: `
    @if (auth.isAuthenticated()) {
      <gelyan-admin-shell>
        <router-outlet />
      </gelyan-admin-shell>
    } @else {
      <main class="px-4">
        <router-outlet />
      </main>
    }
  `,
})
export class AppComponent {
  protected readonly auth = inject(AdminAuthService);
}
