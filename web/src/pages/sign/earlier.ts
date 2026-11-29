import type { SignerView } from '@/lib/api';

export type EarlierSignature = {
  key: string;
  name: string;
  imagePngBase64: string | null;
  typedName: string;
  style: { left: string; top: string; width: string; height: string };
};

/** The signatures earlier parties made on this page, placed where their signature fields are, for drawing read-only. */
export function earlierSignatures(signatures: SignerView['signatures'], page: number): EarlierSignature[] {
  return (signatures ?? []).flatMap((s) =>
    (s.fields ?? [])
      .filter((spot) => spot.page === page)
      .map((spot) => ({
        key: `${s.name}-${s.signedAt}-${spot.page}-${spot.x}-${spot.y}`,
        name: s.name,
        imagePngBase64: s.imagePngBase64 ?? null,
        typedName: s.typedName?.trim() || s.name,
        style: {
          left: `${spot.x * 100}%`,
          top: `${spot.y * 100}%`,
          width: `${spot.width * 100}%`,
          height: `${spot.height * 100}%`,
        },
      })),
  );
}
