import { describe, expect, it } from 'vitest';
import { actedFor, senderOf } from './ActivityPanel';

describe('the sender an integration acted for', () => {
  it('names the person with the API user they acted through', () => {
    const metadata = { senderName: 'Anna Berg', senderEmail: 'anna@example.com' };
    expect(actedFor('api@example.com', metadata)).toBe('Anna Berg (anna@example.com) via api@example.com');
    expect(actedFor('api@example.com', { senderName: 'Anna Berg' })).toBe('Anna Berg via api@example.com');
    expect(actedFor('Anna@Example.com', metadata)).toBe('Anna Berg (anna@example.com)');
  });

  it('shows the actor alone when nobody else is named', () => {
    expect(actedFor('api@example.com', { sha256: 'x' })).toBe('api@example.com');
    expect(actedFor('api@example.com', null)).toBe('api@example.com');
    expect(senderOf({ senderName: ' ', senderEmail: null })).toBeNull();
  });
});
