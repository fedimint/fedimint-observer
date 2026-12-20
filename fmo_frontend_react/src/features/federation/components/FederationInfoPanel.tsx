import type { ReactNode } from 'react';
import type { FederationSummary } from '../../../types/api';
import type { FederationConfig } from '../../../utils/config';
import { Card, CardHeader } from '../../../components/ui/Card';
import { InviteCode } from './InviteCode';
import { TopicHelp } from '../../help/components/TopicHelp';
import { FEDERATION_HELP } from '../../help/lib/federationTopics';
import type { HelpTopic } from '../../help/lib/topic';

interface FederationInfoPanelProps {
  federation: FederationSummary;
  config: FederationConfig | null;

  showInvite: boolean;

  guardiansUnchecked: boolean;
}

function Field({ label, help, children }: { label: string; help: HelpTopic; children: ReactNode }) {
  return (
    <div>
      <dt className="mb-1 flex items-center gap-1 text-xs text-ink-3">{label}<TopicHelp topic={help} /></dt>
      <dd className="text-sm text-ink">{children}</dd>
    </div>
  );
}

/** Modules, deposit confirmations and the invite code; network and gateway pages are in the header */
export function FederationInfoPanel({ federation, config, showInvite, guardiansUnchecked }: FederationInfoPanelProps) {
  const shuttingDown = Boolean(federation.expiry_timestamp);

  return (
    <Card aria-labelledby="federation-info-title" className="flex h-full flex-col">
      <CardHeader id="federation-info-title" title="Federation" />
      <dl className="space-y-3">
        <Field label="Modules" help={FEDERATION_HELP.modules}>
          <div className="flex flex-wrap gap-1.5">
            {config?.modules.map((module) => (
              <span key={module} className="rounded-md bg-surface-3 px-2 py-0.5 font-mono text-xs text-ink-2">{module}</span>
            ))}
          </div>
        </Field>
        <Field label="Confirmations required" help={FEDERATION_HELP.confirmations}>
          <span className="tabular">{config?.confirmationsRequired || 'N/A'}</span>
        </Field>
      </dl>
      {federation.invite && showInvite && !shuttingDown && (
        <div data-tour="fed-invite" className="mt-4 flex flex-1 flex-col justify-end border-t border-line pt-4">
          <div className="mb-2 flex items-center gap-1 text-xs text-ink-3">Invite link<TopicHelp topic={FEDERATION_HELP.invite} /></div>
          {guardiansUnchecked && (
            <p className="mb-2 text-xs text-warn-ink">
              Guardian status could not be checked, so whether this federation accepts new users right now is unknown.
            </p>
          )}
          <InviteCode invite={federation.invite} />
        </div>
      )}
    </Card>
  );
}
