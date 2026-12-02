import type { ManifoldSeatBindingsReport } from '../../../types/api';
import type { Tone } from '../../../components/ui/Status';

const BINDINGS: Record<ManifoldSeatBindingsReport['status'], { tone: Tone; label: string }> = {
  verified: { tone: 'ok', label: 'Assignments verified' },
  invalid: { tone: 'warn', label: 'Assignments failed verification' },
  not_published: { tone: 'neutral', label: 'No assignments published' },
  not_observed: { tone: 'neutral', label: 'Assignments not observed' },
};

export function seatBindingsSummary(report: ManifoldSeatBindingsReport | null) {
  if (!report) return { tone: 'neutral' as Tone, label: 'Not checked' };
  if (report.status === 'not_observed' && !report.has_meta_module) return { tone: 'neutral' as Tone, label: 'No meta module' };
  return BINDINGS[report.status];
}

/** What a seat-binding status means, in a sentence */
export function seatBindingsExplanation(report: ManifoldSeatBindingsReport | null): string {
  if (!report) return 'The observer could not check the Manifold Guardian assignments.';
  switch (report.status) {
    case 'verified':
      return `Each assignment is signed by its Manifold Guardian and matches the federation's config. ${report.distinct_guardians} distinct Manifold Guardian ${report.distinct_guardians === 1 ? 'identity operates' : 'identities operate'} the federation's guardians. Trust credentials are checked separately.`;
    case 'invalid':
      return `The published assignments failed verification. ${report.error ?? 'Observer could not verify the Manifold Guardian identities.'}`;
    case 'not_published':
      return "The federation hasn't published Manifold Guardian assignments in its consensus metadata.";
    case 'not_observed':
      return report.has_meta_module
        ? 'The observer has not read this federation\'s consensus metadata yet.'
        : 'This federation has no meta module for publishing Manifold Guardian assignments.';
  }
}
