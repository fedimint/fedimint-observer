import type { Tone } from '../../../components/ui/Status';
import type { Resilience } from './guardianModel';

export const RESILIENCE: Record<Resilience['level'], { tone: Tone; label: string }> = {
  operational: { tone: 'ok', label: 'Above threshold' },
  at_threshold: { tone: 'warn', label: 'At threshold' },
  below_threshold: { tone: 'crit', label: 'Below threshold' },
  unknown: { tone: 'neutral', label: 'Not determined' },
};

/** How far answers to the observer are from the consensus threshold */
export function resilienceDetail(res: Resilience): string {
  if (res.level === 'unknown') return 'Not enough recent polls';
  if (res.total === 1) return 'Single guardian';
  const spare = res.online - res.threshold;
  if (spare > 0) return `${spare} spare`;
  if (spare === 0) return 'No spare';
  return `${res.threshold - res.online} short`;
}
