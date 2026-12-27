import type { AdminRole } from '../../../types/api';

const styles: Record<AdminRole, string> = {
  owner: 'bg-accent-soft text-accent-ink',
  delegate: 'bg-accent-soft text-accent-ink',
};

export function RoleBadge({ role }: { role: AdminRole }) {
  return <span className={`rounded-sm px-2 py-0.5 text-xs font-medium capitalize ${styles[role]}`}>{role}</span>;
}
