import { useApiResource } from '../../../hooks/useApiResource';
import { api } from '../../../services/api';

export function useTotals() {
  return useApiResource(api.getTotals, [], { label: 'totals' });
}
