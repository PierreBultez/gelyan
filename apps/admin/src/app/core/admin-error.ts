import { HttpErrorResponse } from '@angular/common/http';

export function adminProblemCode(error: unknown): string | null {
  const type = error instanceof HttpErrorResponse ? error.error?.type : null;
  const prefix = 'urn:gelyan:error:';
  return typeof type === 'string' && type.startsWith(prefix) ? type.slice(prefix.length) : null;
}

export function formatAdminApiError(err: unknown, fallback: string): string {
  if (err instanceof HttpErrorResponse && err.error && typeof err.error === 'object') {
    const body = err.error as {
      detail?: string;
      title?: string;
      errors?: Record<string, string[]>;
    };
    const parts: string[] = [];
    if (body.detail) {
      parts.push(body.detail);
    } else if (body.title) {
      parts.push(body.title);
    }
    if (body.errors && typeof body.errors === 'object') {
      const fieldMsgs = Object.entries(body.errors)
        .map(([k, v]) => `${k}: ${Array.isArray(v) ? v.join(', ') : String(v)}`)
        .join(' ; ');
      if (fieldMsgs) {
        parts.push(fieldMsgs);
      }
    }
    if (parts.length > 0) {
      return parts.join(' — ');
    }
  }
  return fallback;
}
