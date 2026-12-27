export type HelpSwatch = 'transactions' | 'volume' | 'ok' | 'minor' | 'major' | 'down' | 'none' | 'neutral';

export interface HelpTerm {
  term: string;
  text: string;
  swatch?: HelpSwatch;
}

export interface HelpLink {
  label: string;
  href: string;
}

export interface HelpTopic {
  title: string;
  body: readonly string[];
  terms?: readonly HelpTerm[];
  link?: HelpLink;
}

export const DOCS = {
  federations: { label: 'How federations work', href: 'https://fedimint.org/guardians/how-federations-work' },
  fedimint: { label: 'How Fedimint works', href: 'https://fedimint.org/users/how-it-works' },
  trust: { label: 'Privacy and trust', href: 'https://fedimint.org/users/privacy-and-trust' },
  wallets: { label: 'Fedimint wallets', href: 'https://fedimint.org/wallets' },
} as const satisfies Record<string, HelpLink>;

export const POLL_PACE = 'The observer normally asks every guardian for its status once a minute. When no guardian of a federation has answered for a day it asks every 10 minutes, and after a week every 30.';
export const UPTIME_WEIGHTING = 'This is an estimate: each status poll counts for the time until the next one was due.';

/** A topic's first paragraph as a legend row of a wider topic, so both show one text */
export function termOf(topic: HelpTopic, term = topic.title): HelpTerm {
  return { term, text: topic.body[0] };
}
