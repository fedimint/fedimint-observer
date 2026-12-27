import { DOCS, POLL_PACE, termOf, UPTIME_WEIGHTING, type HelpTopic } from './topic.ts';

export const GUARDIAN_STATE = {
  online: 'Answered the observer within the last 5 minutes',
  offline: 'Polled recently, but has not answered for more than 5 minutes',
  unknown: 'The observer has no recent poll of this guardian',
} as const;

const guardian: HelpTopic = {
  title: 'Guardian',
  body: ['Guardian ID and name from the federation config. The Manifold Guardian appears when Observer verifies the assignment.'],
};

const status: HelpTopic = {
  title: 'Status',
  body: ['Whether the guardian answers the observer\'s status requests.', POLL_PACE],
  terms: [
    { term: 'Online', text: `${GUARDIAN_STATE.online}.`, swatch: 'ok' },
    { term: 'Offline', text: `${GUARDIAN_STATE.offline}.`, swatch: 'down' },
    { term: 'Unknown', text: `${GUARDIAN_STATE.unknown}.`, swatch: 'neutral' },
  ],
};

const uptime7d: HelpTopic = {
  title: '7d',
  body: ['Share of the observed time in the last 7 days in which the guardian answered the observer. The dot is green from 98%, amber from 90% and red below.', UPTIME_WEIGHTING],
};

const uptime30d: HelpTopic = {
  title: '30d',
  body: ['Share of the observed time in the last 30 days in which the guardian answered the observer. The dot is green from 98%, amber from 90% and red below.', UPTIME_WEIGHTING],
};

const latency: HelpTopic = {
  title: 'Latency',
  body: ['Response time of the latest status request, measured by the observer.'],
};

const version: HelpTopic = {
  title: 'Version',
  body: ['The Fedimint version the guardian reports running.'],
};

const lastSeen: HelpTopic = {
  title: 'Last seen',
  body: ['When the guardian last answered the observer. A time marked ≈ comes from hourly history and is accurate to the hour.'],
};

const session: HelpTopic = {
  title: 'Session',
  body: [
    'Latest consensus session the guardian reports; the badge shows how far it trails the furthest guardian.',
    'Guardians agree on transactions in numbered sessions, so a guardian that trails has not caught up with the federation.',
  ],
};

const manifold: HelpTopic = {
  title: 'Manifold',
  body: ['"Binding verified" means a signed assignment names the Manifold Guardian identity that runs this guardian, and the observer verified it. "Not bound" means there is no verified assignment.'],
};

const issues: HelpTopic = {
  title: 'Issues',
  body: ['Open warnings about this guardian: not answering, trailing in sessions or Bitcoin block height, or an announced shutdown. Select the guardian to read them.'],
};

const table: HelpTopic = {
  title: 'Reading a guardian',
  body: [
    'Guardians run the federation together, and it keeps working while enough of them agree. Each guardian lost leaves less margin, and one too many stops the federation.',
    'Offline means the guardian is not answering the observer. That alone does not show that the guardian, or the federation, is down.',
  ],
  terms: [
    termOf(status),
    { term: '7d and 30d', text: 'Estimated share of the observed time in the last 7 and 30 days in which the guardian answered the observer.' },
    termOf(latency),
    termOf(version),
    termOf(lastSeen),
    termOf(session),
    termOf(manifold),
    termOf(issues),
  ],
  link: DOCS.federations,
};

const connectivity: HelpTopic = {
  title: 'Peer connectivity',
  body: [
    'Each row is one answering guardian\'s own report of its connections to the others. The observer cannot see the P2P network itself.',
    'A guardian can answer the observer and still be cut off from its peers, which this table shows.',
  ],
  terms: [
    { term: 'Connected', text: 'The reporter has a P2P connection to the peer.', swatch: 'ok' },
    { term: 'Disconnected', text: 'The reporter has no connection to the peer.', swatch: 'down' },
    { term: 'Flagged', text: 'The reporter says the peer is not contributing to consensus.', swatch: 'minor' },
    { term: 'No report', text: 'The reporter did not say.', swatch: 'neutral' },
  ],
};

const assignments: HelpTopic = {
  title: 'Manifold Guardian assignments',
  body: [
    'Which Manifold Guardian identity runs each guardian, from signed assignments the federation publishes in its consensus metadata.',
    'The observer checks each signature against the federation\'s config. Trust credentials of the identities are checked separately.',
  ],
  terms: [
    { term: 'Guardian ID', text: 'The guardian the assignment is for.' },
    { term: 'Manifold Guardian', text: 'The name of the identity, derived from its key. Select it for the identity\'s profile.' },
    { term: 'Key', text: 'The identity\'s public key. Two keys can share a name, so compare keys.' },
    { term: 'Signed', text: 'When the assignment was signed.' },
  ],
};

const changes: HelpTopic = {
  title: 'Manifold Guardian changes',
  body: ['Every time the observer saw a guardian\'s verified assignment change from one Manifold Guardian identity to another, newest first.'],
};

const identity: HelpTopic = {
  title: 'Identity',
  body: ['Who this guardian is, from the federation config and its Manifold Guardian assignment.'],
  terms: [
    { term: 'Guardian ID', text: 'Its number among the federation\'s guardians, starting at 0.' },
    { term: 'API endpoint', text: 'The address clients and the observer reach it at.' },
    { term: 'Guardian key', text: 'The public key it signs consensus messages with.' },
    { term: 'Manifold Guardian', text: 'The identity a verified assignment names as running it.' },
  ],
};

const blockHeight: HelpTopic = {
  title: 'Block height',
  body: ['The latest Bitcoin block the guardian\'s node reports. With wallet v2 it is estimated from the block count the guardians agree on. "Behind" means it is more than 6 blocks behind the observer\'s own view of the chain.'],
};

const timeline: HelpTopic = {
  title: 'Health timeline',
  body: ['Share of the observed time in which this guardian answered the observer, in each 4-hour block of the last 7 days, oldest on the left, with its mean response time over 30 days.', UPTIME_WEIGHTING],
};

export const GUARDIAN_HELP = {
  guardian, status, uptime7d, uptime30d, latency, version, lastSeen, session, manifold, issues, table,
  connectivity, assignments, changes, identity, blockHeight, timeline,
};
