import { useState } from 'react';
import type { GuardianHealthWindow } from '../types/api';
import { DataStamp } from '../components/ui/DataStamp';
import { Segmented } from '../components/ui/Segmented';
import { useFederation } from '../features/federation/hooks/useFederation';
import { prefetchGuardianHistory, useGuardianHistory, useGuardianObservability } from '../features/guardians/hooks/useGuardianObservability';
import { WINDOW_OPTIONS } from '../features/guardians/lib/heatmap';
import { ReliabilityPanels } from '../features/reliability/components/ReliabilityPanels';

export function FederationReliability() {
  const { id, config } = useFederation();
  const { rows, resilience } = useGuardianObservability(id, config);
  const [window, setWindow] = useState<GuardianHealthWindow>('7d');
  const history = useGuardianHistory(id, window);

  return (
    <div>

      <div className="mb-4 flex flex-col-reverse gap-2 sm:mb-5 sm:flex-row sm:items-center sm:justify-between">
        <DataStamp kind="historical" at={history.data?.generated_at} scope={`${history.data?.window ?? window} window`} />

        <div className="self-start sm:self-auto">
          <Segmented
            label="Time range"
            options={WINDOW_OPTIONS}
            value={window}
            onChange={setWindow}
            onIntent={(next) => prefetchGuardianHistory(id, next)}
          />
        </div>
      </div>

      <ReliabilityPanels history={history} window={window} rows={rows} resilience={resilience} />
    </div>
  );
}
