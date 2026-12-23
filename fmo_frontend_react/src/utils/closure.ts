import type { ClosureStatement } from '../types/api';
import { formatNumber } from './format.ts';

/** Whether as many guardians signed the statement as the federation needed to act */
export function isConfirmed(closure: Pick<ClosureStatement, 'signers' | 'threshold'>): boolean {
  return closure.signers.length >= closure.threshold;
}

export function signerSummary(closure: Pick<ClosureStatement, 'signers' | 'total'>): string {
  return `Signed by ${closure.signers.length} of ${closure.total} guardians`;
}

export function signerNames(signers: number[]): string {
  return `${signers.length === 1 ? 'Guardian' : 'Guardians'} ${signers.join(', ')}`;
}

/** The link if it is plain `https` without credentials, else null */
export function httpsLink(value: string | null | undefined): string | null {
  if (!value) return null;
  try {
    const url = new URL(value);
    return url.protocol === 'https:' && !url.username && !url.password ? url.href : null;
  } catch {
    return null;
  }
}

export function formatSats(sats: number): string {
  return `${formatNumber(sats)} ${sats === 1 ? 'sat' : 'sats'}`;
}
