import { Icon } from '../../../components/ui/Icon';
import type { HelpSwatch, HelpTopic } from '../lib/topic';

const SWATCH: Record<HelpSwatch, string> = {
  transactions: 'bg-[#3b82f6]',
  volume: 'bg-ok',
  ok: 'bg-ok',
  minor: 'bg-warn',
  major: 'bg-serious',
  down: 'bg-crit',
  none: 'cell-empty',
  neutral: 'bg-line-strong',
};

/** A help topic's text, legend and docs link: the same in its popover and in its tour step */
export function TopicBody({ topic }: { topic: HelpTopic }) {
  return (
    <>
      {topic.body.map((paragraph) => <p key={paragraph} className="mt-1.5 first:mt-0">{paragraph}</p>)}
      {topic.terms && (
        <dl className="mt-2 space-y-1 border-t border-line pt-2">
          {topic.terms.map(({ term, text, swatch }) => (
            <div key={term}>
              <dt className="inline font-medium text-ink">
                {swatch && <span aria-hidden="true" className={`mr-1.5 inline-block size-2 rounded-[2px] ${SWATCH[swatch]}`} />}
                {term}
              </dt>
              {' '}
              <dd className="inline">{text}</dd>
            </div>
          ))}
        </dl>
      )}
      {topic.link?.href.startsWith('https://') && (
        <a href={topic.link.href} target="_blank" rel="noreferrer" className="mt-2 inline-flex items-center gap-1 rounded font-medium text-accent-ink hover:underline">
          {topic.link.label}
          <Icon name="arrowRight" className="size-3" />
        </a>
      )}
    </>
  );
}
