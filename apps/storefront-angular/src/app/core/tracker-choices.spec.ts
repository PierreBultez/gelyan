import { CHOICE_LIFETIME, readDecision } from './tracker-choices';

describe('versioned optional tracker decisions', () => {
  const at = Date.UTC(2026, 9, 15);
  for (const allowed of [true, false]) {
    it('expires ' + (allowed ? 'permission' : 'refusal') + ' on version change or at six months', () => {
      const raw = JSON.stringify({ version: 'v1', allowed, at });
      expect(readDecision(raw, 'v1', at + CHOICE_LIFETIME - 1)?.allowed).toBe(allowed);
      expect(readDecision(raw, 'v1', at + CHOICE_LIFETIME)).toBeNull();
      expect(readDecision(raw, 'v2', at)).toBeNull();
      expect(readDecision(raw, 'v1', at - 1)).toBeNull();
    });
  }
  it('does not interpret dismissal timestamps, malformed storage or truthy strings as consent', () => {
    for (const raw of [null, String(at), '{', JSON.stringify({ at, allowed: 'true', version: 'v1' })]) {
      expect(readDecision(raw, 'v1', at)).toBeNull();
    }
  });
});
