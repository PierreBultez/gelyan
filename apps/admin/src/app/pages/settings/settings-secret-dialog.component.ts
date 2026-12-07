import { Component, inject, signal } from '@angular/core';
import { FormField, FormRoot, form, required } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { MAT_DIALOG_DATA, MatDialogModule, MatDialogRef } from '@angular/material/dialog';
import { MatFormFieldModule } from '@angular/material/form-field';
import { MatInputModule } from '@angular/material/input';

@Component({
  selector: 'gelyan-settings-secret-dialog',
  imports: [FormField, FormRoot, MatButtonModule, MatDialogModule, MatFormFieldModule, MatInputModule],
  template: `
    <h2 mat-dialog-title>{{ data.action }} · {{ data.label }}</h2>
    <form [formRoot]="fields">
      <mat-dialog-content class="grid gap-3">
        <p>Le secret sera enregistré avec les autres modifications de cette page.</p>
        <mat-form-field appearance="outline">
          <mat-label>Nouveau secret</mat-label>
          <input matInput [type]="revealed() ? 'text' : 'password'" autocomplete="new-password" [formField]="fields.secret" />
        </mat-form-field>
        <button matButton type="button" class="justify-self-start" (click)="revealed.set(!revealed())">
          {{ revealed() ? 'Masquer le secret' : 'Afficher le secret' }}
        </button>
      </mat-dialog-content>
      <mat-dialog-actions align="end">
        <button matButton type="button" mat-dialog-close>Annuler</button>
        <button matButton="filled" type="submit" [disabled]="fields().invalid()">Appliquer</button>
      </mat-dialog-actions>
    </form>
  `,
})
export class SettingsSecretDialogComponent {
  protected readonly data = inject<{ label: string; action: string }>(MAT_DIALOG_DATA);
  private readonly ref = inject(MatDialogRef<SettingsSecretDialogComponent, string>);
  protected readonly revealed = signal(false);
  private readonly model = signal({ secret: '' });
  protected readonly fields = form(this.model, (path) => required(path.secret), {
    submission: { action: async () => { this.ref.close(this.model().secret); } },
  });
}
