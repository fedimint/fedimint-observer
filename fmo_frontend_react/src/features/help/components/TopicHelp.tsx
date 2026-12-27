import type { ReactNode } from 'react';
import { HelpTip } from '../../../components/ui/HelpTip';
import type { HelpTopic } from '../lib/topic';
import { TopicBody } from './TopicBody';

interface TopicHelpProps {
  topic: HelpTopic;
  children?: ReactNode;
  className?: string;
}

/** The "i" of one help topic; `children` adds what the page knows right now, such as counts */
export function TopicHelp({ topic, children, className }: TopicHelpProps) {
  return (
    <HelpTip label={`Help: ${topic.title}`} title={topic.title} className={className}>
      <TopicBody topic={topic} />
      {children && <p className="mt-1.5">{children}</p>}
    </HelpTip>
  );
}
