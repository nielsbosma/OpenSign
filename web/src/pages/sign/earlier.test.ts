import { describe, expect, it } from 'vitest';
import type { SignerView } from '@/lib/api';
import { earlierSignatures } from './earlier';

const signed = (over: Partial<SignerView['signatures'][number]>): SignerView['signatures'][number] => ({
  name: 'Carl',
  role: 'signer',
  signedAt: '2026-01-02T10:00:00Z',
  method: 'standard',
  you: false,
  fields: [],
  ...over,
});

describe('earlierSignatures', () => {
  it('places each signature in its fields on that page only', () => {
    const signatures = [
      signed({ imagePngBase64: 'iVBOR', fields: [{ page: 0, x: 0.1, y: 0.7, width: 0.3, height: 0.06 }] }),
      signed({ name: 'Dana', typedName: 'Dana D.', fields: [{ page: 1, x: 0.5, y: 0.2, width: 0.25, height: 0.05 }] }),
    ];
    const first = earlierSignatures(signatures, 0);
    expect(first).toHaveLength(1);
    expect(first[0]).toMatchObject({ name: 'Carl', imagePngBase64: 'iVBOR', style: { left: '10%', top: '70%', width: '30%' } });
    expect(earlierSignatures(signatures, 1)[0]).toMatchObject({ imagePngBase64: null, typedName: 'Dana D.', style: { top: '20%' } });
    expect(earlierSignatures(signatures, 2)).toEqual([]);
  });

  it('falls back to the name when nothing was typed or drawn, and skips approvals without fields', () => {
    expect(earlierSignatures([signed({ fields: [{ page: 0, x: 0, y: 0, width: 1, height: 1 }] })], 0)[0]?.typedName).toBe('Carl');
    expect(earlierSignatures([signed({ role: 'approver' })], 0)).toEqual([]);
  });
});
